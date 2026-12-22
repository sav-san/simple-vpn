"""Smoke tests on the packaged renderer with simulated IPC and no network."""

import re
import sys
from pathlib import Path

from playwright.sync_api import expect, sync_playwright


out = Path(sys.argv[1]).resolve()
root = out / 'dist/resources/app'

with sync_playwright() as p:
    browser = p.chromium.launch(executable_path='/usr/bin/chromium')
    page = browser.new_page(viewport={'width': 1013, 'height': 662})
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.on('console', lambda m: errors.append(m.text) if m.type == 'error' else None)

    def asset(route):
        path = root / route.request.url.split('/', 3)[-1]
        if path.is_file() and root in path.resolve().parents:
            route.fulfill(path=path)
        else:
            route.abort()

    page.route('**/*', asset)
    page.clock.install()
    page.add_init_script(r"""
      (() => {
        const names = ['Latvia','Sweden','Estonia','Netherlands','Germany',
                       'Finland','Poland','France','Switzerland','Norway'];
        const servers = names.map((name,i) => ({
          name, id:'s'+i, protocol:'VLESS', transport:'TCP', security:'Reality'
        }));
        const group = {
          title:'Europe Network', id:'g0', servers, remote:true, updated:Date.now(),
          usage:{upload:0, download:340*1073741824, total:750*1073741824,
                 expire:Math.floor(Date.now()/1000)+2419200}
        };
        const empty = {phase:'stopped',activeId:null,wanted:false,started:0};
        const data = {
          ...empty, groups:[], selectedId:null, pings:{}, mode:'mixed',
          defaultRoute:'vpn', auto:false, rules:[], logs:[]
        };
        window.fixture = {
          data,
          unavailable:false,
          connect() {
            Object.assign(data,{
              groups:[group], phase:'online', activeId:'s0', selectedId:'s0',
              pings:Object.fromEntries([23,36,39,47,51,55,60,74,89,101].map((n,i)=>['s'+i,n])),
              mode:'mixed', wanted:true, auto:true, started:Date.now()-1092000,
              check:{kind:'health',started:Date.now()-3800,finished:Date.now()-3500,nextAt:Date.now()+11500}
            });
          }
        };
        window.desktop = {
          async call(cmd, d) {
            if (window.fixture.unavailable) throw Error('Нет связи с фоновой задачей');
            if (cmd==='analytics') {
              const end=Date.now();
              const samples=Array.from({length:151},(_,i)=>{
                const down=Math.round(4300000+2600000*Math.sin(i/9)+1200000*Math.sin(i*7)+300000*Math.cos(i));
                const up=Math.round(900000+540000*Math.cos(i/8)+100000*Math.sin(i*22));
                return {time:end-300000+i*2000,down,up,vpnDown:Math.round(.7*down),vpnUp:Math.round(.65*up)};
              });
              return {samples,events:[{time:end-203000,name:'Germany'},{time:end-81000,name:'Latvia'}]};
            }
            if (cmd==='processes')return [
              {name:'Discord.exe',path:'C:\\Apps\\Discord\\app-1.6.1\\Discord.exe',pid:1234},
              {name:'Firefox.exe',path:'C:\\Program Files\\Mozilla Firefox\\Firefox.exe',pid:7788},
              {name:'Zoom.exe',path:'C:\\Работа\\Zoom.exe',pid:9}
            ];
            if (cmd==='test') data.test={started:Date.now(),done:3,total:10};
            if (cmd === 'options') Object.assign(data,d);
            if (cmd === 'stop') Object.assign(data,empty,{check:null,test:null});
            return structuredClone(data);
          },
          onImport(){}
        };
      })();
    """)
    page.goto('http://127.0.0.1:3109/index.html')
    timer = page.locator('#timer')

    def check_timer(visible):
        if visible:
            expect(timer).to_be_visible()
            expect(timer).to_have_text(re.compile(r'^\d{2}:\d{2}:\d{2}$'))
            assert timer.text_content() != '00:00:00'
        else:
            expect(timer).to_be_hidden()
            expect(timer).to_have_text('')

    def check_state(visible, *, unavailable=False, **state):
        # Exercise the renderer's real periodic polling and clock, including
        # a clock tick after the transition, without sleeping between cases.
        page.evaluate("""({state,unavailable}) => {
          Object.assign(window.fixture.data,state);
          window.fixture.unavailable = unavailable;
        }""", {'state': state, 'unavailable': unavailable})
        page.clock.fast_forward(1200)
        check_timer(visible)
        page.clock.fast_forward(1200)
        check_timer(visible)

    expect(page.locator('#groups [data-a=add]')).to_be_visible()
    expect(page.locator('.server')).to_have_count(0)
    check_timer(False)
    for action in ('expand', 'add', 'servers', 'settings', 'auto', 'analytics', 'logs', 'about'):
        icon = page.locator(f'nav [data-a="{action}"] svg')
        expect(icon).to_be_visible()
        assert icon.evaluate("""el => {
          const box = el.getBoundingClientRect();
          const parent = el.closest('button').getBoundingClientRect();
          const graphic = el.getBBox();
          return graphic.width > 0 && graphic.height > 0 &&
            box.left >= parent.left && box.top >= parent.top &&
            box.right <= parent.right && box.bottom <= parent.bottom;
        }"""), f'Missing or clipped navigation icon: {action}'
    page.click('nav [data-a=expand]')
    expect(page.locator('nav [data-a=expand] svg')).to_be_visible()
    page.click('nav [data-a=expand]')

    page.mouse.move(0, 0)
    page.evaluate('window.fixture.connect()')
    page.clock.fast_forward(1200)
    expect(page.locator('.server')).to_have_count(10)
    check_timer(True)
    page.screenshot(animations='disabled', path=out / 'VPN-Tester.png')
    expect(page.locator('[data-a=test]')).to_have_count(1)
    ping=page.locator('#ping')
    expect(ping).to_contain_text('Авто через')
    assert ping.bounding_box()['y']>page.locator('#power').bounding_box()['y']+page.locator('#power').bounding_box()['height']
    page.click('[data-a=analytics]')
    expect(page.locator('.plot')).to_have_count(2)
    expect(page.locator('.event')).to_have_count(2)
    expect(page.locator('.event').first).to_contain_text('Latvia')
    page.mouse.move(0,0)
    page.screenshot(animations='disabled',path=out / 'VPN-Tester-Analytics.png')
    page.click('[data-source=vpn]')
    expect(page.locator('[data-source=vpn]')).to_have_attribute('aria-pressed','true')
    page.click('[data-range="1"]')
    expect(page.locator('.event')).to_have_count(0)
    page.click('nav [data-a=servers]')
    ping.click()
    expect(ping).to_contain_text('3 / 10')
    expect(page.locator('#status')).to_have_text('Подключён')
    check_timer(True)
    page.evaluate("""() => {
        const data = window.fixture.data;
        data.test=null;
        data.check={kind:'health',started:Date.now()-400,done:0,total:0};
    }""")
    page.clock.fast_forward(1200)
    expect(ping).to_contain_text('Автопроверка')
    expect(ping).to_be_disabled()
    expect(page.locator('#status')).to_have_text('Подключён')
    expect(page.locator('#power')).to_be_enabled()
    expect(page.locator('#note')).to_be_empty()
    check_timer(True)
    page.evaluate("""() => {
      const end=Date.now();
      window.fixture.data.check={kind:'health',started:end-2500,finished:end,nextAt:end+15000};
    }""")
    page.clock.fast_forward(1200)
    expect(ping).to_contain_text('Автопроверка завершена')
    expect(ping).to_contain_text('2,5 с')
    expect(ping).to_contain_text('Авто через')
    expect(ping).to_be_enabled()
    before = timer.text_content()
    check_state(True, phase='testing')
    assert timer.text_content() != before
    check_state(True, phase='degraded')
    check_state(True, phase='switching')
    check_state(False, phase='offline')  # stale activeId and started
    check_state(False, phase='online', mode='direct')
    check_state(False, mode='mixed', activeId=None)
    check_state(False, activeId='s0', started=0)
    page.evaluate('window.fixture.connect()')
    check_state(True)
    check_state(False, unavailable=True)
    check_state(True)

    page.fill('#search', 'lat')
    expect(page.locator('.server')).to_have_count(1)
    page.fill('#search', '')
    page.click('[data-a=settings]')
    page.click('[data-a=processes]')
    expect(page.locator('.process')).to_have_count(3)
    page.screenshot(animations='disabled',path=out / 'VPN-Tester-Processes.png')
    page.fill('#processQuery','1234')
    expect(page.locator('.process')).to_have_count(1)
    page.click('.process')
    assert page.input_value('#path')==r'C:\Apps\Discord\app-1.6.1\Discord.exe'
    page.select_option('dialog select','direct')
    page.click('[data-a=saveRule]')
    expect(page.locator('.rule')).to_contain_text('Discord.exe')
    page.click('[data-a=remove]')
    page.click('[data-a=rule][data-id=folder]')
    page.click('[data-a=discord]')
    assert page.input_value('#path') == r'%LOCALAPPDATA%\Discord'
    page.fill('#path', r'C:\Users\Alex\AppData\Local\Discord')
    page.click('[data-a=saveRule]')
    expect(page.locator('.rule')).to_be_visible()
    page.screenshot(animations='disabled', path=out / 'VPN-Tester-Rules.png')
    page.select_option('select[data-change=rule]', 'vpn')
    page.click('[data-a=remove]')

    dark_bg = page.locator('body').evaluate('el => getComputedStyle(el).backgroundColor')
    page.click('[data-a=theme]')
    expect(page.locator('[data-a=theme]')).to_have_attribute('aria-checked', 'true')
    assert page.locator('body').evaluate('el => getComputedStyle(el).backgroundColor') != dark_bg
    check_timer(True)
    page.click('[data-a=theme]')
    expect(page.locator('[data-a=theme]')).to_have_attribute('aria-checked', 'false')
    page.click('[data-a=auto]')
    page.click('[data-a=toggleAuto]')
    page.click('[data-a=toggleAuto]')
    page.click('[data-a=autoYes]')
    page.click('[data-a=add]')
    expect(page.locator('dialog')).to_be_visible()
    page.click('[data-a=close]')
    page.click('#power')
    page.click('[data-a=servers]')
    expect(page.locator('#status')).to_have_text('Отключён')
    check_timer(False)
    expect(page.locator('.server')).to_have_count(10)
    page.mouse.move(0, 0)
    page.screenshot(animations='disabled', path=out / 'VPN-Tester-Off.png')
    ping.click()
    expect(ping).to_contain_text('Проверка пинга')
    expect(page.locator('#status')).to_have_text('Отключён')
    check_state(False, phase='testing')  # standalone ping, no VPN
    expect(page.locator('#status')).to_have_text('Отключён')
    expect(page.locator('#power')).to_be_enabled()
    check_state(False, phase='stopped')
    page.set_viewport_size({'width': 880, 'height': 570})
    assert page.locator('#ping').bounding_box()['y'] < 540
    assert not errors, errors
    browser.close()
    print('Renderer OK')
