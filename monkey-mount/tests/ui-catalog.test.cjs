'use strict';
const fs=require('node:fs');
const path=require('node:path');
// Display-only regression tests, no network requests or real game files.
function testCatalogHint(html) {
 const lines=html.split('\n');
 function get(n) {
  const i=lines.findIndex(x=>x.startsWith('function '+n+'('));
  if(i<0)throw Error('Missing function: '+n);
  return lines[i].endsWith('}')?lines[i]:lines.slice(i,lines.findIndex((x,j)=>j>i&&x==='}')+1).join('\n');
 }
 const labels=lines.find(x=>x.startsWith('const formatLabels='));
 const fn=new Function(labels+'\n'+['prettyFormat','rc3SourceLabel','rc3Format','rc3DualReadyLabel'].map(get).join('\n')+'\nreturn rc3DualReadyLabel;')();
 const usb={kind:'local',path:'/mnt/usb0/example',game:{format:'folder',packing:'zstd'}};
 const net={kind:'network',game:{format:'zstd'}};
 const pkg={kind:'local',path:'/mnt/usb0/example.pkg',game:{format:'debug_pkg'}};
 const max={...usb,game:{...usb.game,packing:'ZSTD-MAX22'}};
 const maxNet={...net,game:{format:'zstd-max22'}};
 const cases=[
 ['USB and network',[usb,net],'DUAL FOUND'],
 ['USB MAX22 and network',[max,net],'DUAL FOUND'],
 ['USB and network MAX22',[usb,maxNet],'DUAL FOUND'],
 ['both MAX22',[max,maxNet],'DUAL FOUND'],
 ['extra PKG',[usb,net,pkg],'DUAL FOUND'],
 ['USB only',[usb],null],
 ['network only',[net],null],
 ['PKG and network',[pkg,net],null],
 ['SSD and network',[{...usb,path:'/data/example'},net],null],
 ['installed record only',[usb,{...net,installedOnly:true}],null],
 ['different format',[{...usb,game:{format:'folder',packing:'lz4'}},net],null],
 ['no sources',[],null]
 ];
 return cases.map(([name,sources,expected])=>{
  const actual=fn({sources});if(actual!==expected)throw Error(name+': '+actual+' != '+expected);
  return name;
 });
}
const html=fs.readFileSync(path.join(__dirname,'../vendor/kraken-runtime/src/ui.html'),'utf8');
for(const name of testCatalogHint(html))console.log('PASS '+name);
