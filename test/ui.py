"""Smoke tests on packaged renderer, with deterministic IPC data and no network."""
from pathlib import Path
from playwright.sync_api import sync_playwright
import sys
root=Path(sys.argv[1]).resolve()/'dist/resources/app'
out=Path(sys.argv[1]).resolve()
with sync_playwright() as p:
    browser=p.chromium.launch(executable_path='/usr/bin/chromium')
    page=browser.new_page(viewport={'width':1013,'height':662})
    errors=[]
    page.on('pageerror',lambda e: errors.append(str(e)))
    page.on('console',lambda m: print(m.text) if m.type=='error' else None)
    def asset(route):
        path=root/route.request.url.split('/',3)[-1]
        if path.is_file() and root in path.resolve().parents:
            route.fulfill(path=path)
        else:
            route.abort()
    page.route('**/*',asset)
    page.add_init_script(r"""
      const names=['Latvia','Sweden','Estonia','Netherlands','Germany','Finland','Poland','France','Switzerland','Norway'];
      const servers=names.map((name,i)=>({name,id:'s'+i,protocol:'VLESS',transport:'TCP',security:'Reality'}));
      const data={groups:[{title:'Europe Network',id:'g0',servers,remote:true,updated:Date.now(),usage:{upload:0,download:340*1073741824,total:750*1073741824,expire:Math.floor(Date.now()/1000)+2419200}}],
          phase:'online',activeId:'s0',selectedId:'s0',pings:Object.fromEntries([23,36,39,47,51,55,60,74,89,101].map((n,i)=>['s'+i,n])),
          mode:'mixed',defaultRoute:'vpn',wanted:true,auto:true,rules:[],started:Date.now()-1092000,logs:[]};
      window.desktop={call:async(cmd,d)=>{
        if(cmd==='options')Object.assign(data,d);
        if(cmd==='stop')Object.assign(data,{phase:'stopped',activeId:null,wanted:false,started:0});
        return structuredClone(data);
      },onImport(){}};
    """)
    page.goto('http://127.0.0.1:3109/index.html')
    page.locator('.server').first.wait_for(timeout=4000)
    page.screenshot(path=out/'VPN-Tester.png')
    page.fill('#search','lat')
    assert page.locator('.server').count()==1
    page.click('[data-a=settings]')
    page.click('[data-a=rule][data-id=folder]')
    page.click('[data-a=discord]')
    assert page.input_value('#path')==r'%LOCALAPPDATA%\Discord'
    page.fill('#path',r'C:\Users\Alex\AppData\Local\Discord')
    page.click('[data-a=saveRule]')
    page.locator('.rule').wait_for(timeout=3000)
    page.screenshot(path=out/'VPN-Tester-Rules.png')
    page.select_option('select[data-change=rule]','vpn')
    page.click('[data-a=remove]')
    page.click('[data-a=auto]')
    page.click('[data-a=toggleAuto]')
    page.click('[data-a=toggleAuto]')
    page.click('[data-a=autoYes]')
    page.click('[data-a=add]')
    page.locator('dialog').is_visible()
    page.click('[data-a=close]')
    page.click('#power')
    page.set_viewport_size({'width':880,'height':570})
    page.click('[data-a=servers]')
    assert 'Отключён' in page.locator('#status').text_content()
    assert page.locator('#ping').bounding_box()['y'] < 540
    assert not errors,errors
    browser.close()
    print('Renderer OK')
