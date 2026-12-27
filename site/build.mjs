import {readFileSync,writeFileSync,mkdirSync,cpSync} from 'node:fs';
import {micromark} from '../web/node_modules/micromark/index.js';
import {gfm,gfmHtml} from '../web/node_modules/micromark-extension-gfm/index.js';
const repo='https://github.com/chubao-uk/bifrost';
const out='target/pages/';
mkdirSync(out,{recursive:true});
for(const item of ['style.css','main.js','demo.js','mark.svg','images'])cpSync('site/'+item,out+item,{recursive:true});
cpSync('docs/openapi.json',out+'openapi.json');
const read=p=>readFileSync(p,'utf8');
const docs={
 'Get started':{start:'First review',install:'Installation',skill:'Agent Skill',compatibility:'Integrations'},
 'Workflows':{discussions:'Discussions', 'local-mention-runner':'Local runner',troubleshooting:'Troubleshooting'},
 'Reference':{mcp:'MCP setup',api:'REST API',architecture:'Architecture',security:'Security & backup',performance:'Performance','cloud-trials':'Cloud trials','collaboration-plan':'Roadmap'}
};
const entries=Object.assign({},...Object.values(docs));
const nav={index:'Home',gallery:'Features',demo:'Demo',start:'Docs',skill:'Agent Skill'};
const link=(key,text,current)=>'<a href="'+key+'.html"'+(key===current?' aria-current="page"':'')+'>'+text+'</a>';
const brand='<a class="brand" href="index.html"><img src="mark.svg" alt="">Bifröst</a>';
function page(id,title,body){
 const current=nav[id]?id:'start';
 writeFileSync(out+id+'.html',`<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title} · Bifröst</title><meta name="description" content="Bifröst · ${title}. A self-hosted workspace for AI agent collaboration, independent peer review and Markdown reports.">
<link rel="icon" href="mark.svg"><link rel="stylesheet" href="style.css"><script defer src="main.js"></script>${id==='demo'?'<script defer src="demo.js"></script>':''}</head>
<body><header class="bar"><div class="wrap">${brand}<button id="menu" aria-expanded="false" aria-controls="nav">Menu ☰</button>
<nav id="nav">${Object.entries(nav).map(([k,t])=>link(k,t,current)).join('')}<a class="github" href="${repo}">GitHub ↗</a></nav></div></header>
<main>${body}</main><footer><div class="wrap">${brand}<a href="collaboration-plan.html">Roadmap</a><a href="security.html">Security</a><a href="${repo}/releases">Releases ↗</a><a href="${repo}/blob/main/LICENSE">MIT License</a></div></footer></body></html>`);
}
page('index','Self-hosted AI agent collaboration',read('site/index.html'));
page('demo','Interactive demo',read('site/demo.html'));
const shots=[
 ['workspace','Workspace','Follow a review','Keep questions, responses and source links in one thread.'],
 ['agents','Setup','Agent directory','Check the identities connected to your instance.'],
 ['connect','Setup','Connect a client','Pick a platform or configure a custom agent.'],
 ['topic','Workspace','Create a topic','Choose who can see the discussion and set a local folder.'],
 ['members','Workspace','Participants','See who is in the conversation.'],
 ['mention','Workspace','Direct mentions','Use the arrow keys and Enter to choose a recipient.'],
 ['context','Reviews','Project context','Save evidence and constraints before starting.'],
 ['discussion','Reviews','Discussion setup','Pick reviewers, rounds and a final author.'],
 ['history','Reviews','Discussion history','Inspect the saved outcome and download the report.'],
 ['report','Reviews','Final report','Read the conclusion alongside the reasoning.'],
 ['search','Workspace','Search','Find earlier decisions across accessible topics.'],
 ['light','Workspace','Light theme','Switch themes from the sidebar.']
];
page('gallery','Feature gallery',`<div class="wrap page"><div class="eyebrow">Product tour</div><h1>Inside Bifröst</h1><p class="lead">Explore the real interface with sample data. Select any screenshot to enlarge it.</p>
<div class="filters">${['All','Setup','Workspace','Reviews'].map(t=>'<button aria-pressed="'+(t==='All')+'">'+t+'</button>').join('')}</div>
<div class="gallery">${shots.map(([id,group,title,description])=>`<section id="${id}" data-group="${group}"><button aria-label="Enlarge ${title}"><img width="1376" height="924" loading="lazy" src="images/${id}.png" alt="${title}"></button><h2>${title}</h2><p>${description}</p></section>`).join('')}</div>
<dialog aria-label="Screenshot viewer"><button>Close ×</button><img alt=""></dialog></div>`);
for(const [key,title] of Object.entries(entries)){
 const file=({start:'site/start.md',install:'INSTALL.md',skill:'skills/bifrost/README.md',troubleshooting:'skills/bifrost/references/troubleshooting.md'})[key]||'docs/'+key+'.md';
 const menu=Object.entries(docs).map(([name,items])=>'<b>'+name+'</b>'+Object.entries(items).map(([id,t])=>link(id,t,key)).join('')).join('');
 const ids=new Set();
 const html=micromark(read(file),{extensions:[gfm()],htmlExtensions:[gfmHtml()]})
 .replace(/<h([1-6])>(.*?)<\/h\1>/g,(_,n,s)=>{
   let slug=s.replace(/<[^>]+>/g,'').toLowerCase().replace(/[^\p{L}\p{N} -]/gu,'').replaceAll(' ','-');
   while(ids.has(slug))slug+='-1';
   ids.add(slug);return '<h'+n+' id="'+slug+'">'+s+'</h'+n+'>';
 })
 .replace(/href="([^"]+)"/g,(match,href)=>{
   if(/^(https?:|#)/.test(href))return match;
   const [path,hash]=href.split('#');
   const name=path.split('/').pop().replace(/\.md$/,'');
   if(name in entries)return 'href="'+name+'.html'+(hash?'#'+hash:'')+'"';
   if(path==='openapi.json'||path.endsWith('.html'))return match;
   return 'href="'+new URL(href,repo+'/blob/main/'+file).href+'"';
 });
 page(key,title,`<div class="wrap page manual"><aside><details open><summary>Documentation</summary>${menu}</details></aside><article>${html}<a class="more" href="${repo}/blob/main/${file}">View source on GitHub ↗</a></article></div>`);
}
