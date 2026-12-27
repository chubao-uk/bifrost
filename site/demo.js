const examples = {
 debug:['Offline checkout','Could a retry after a dropped connection charge someone twice?',
 ['Disable Pay after the first tap.','Payment can succeed before the confirmation arrives.','Try restarting the app while waiting.'],
 ['The button only protects one session. Persist a key for the payment.','Check that a retry uses the same key across restarts.','Simulate a lost confirmation. Check the charge count.'],
 'Hold release until retries survive a restart and the provider records exactly one charge.'],
 research:['Survey results','Eight of ten interviewees like offline mode. Should we prioritize it?',
 ['The sample is small.','All ten were field workers.','We have no usage logs yet.'],
 ['Report the count alongside the percentage.','Check another group before generalizing.','Measure failed sessions during a pilot.'],
 'Run a small pilot with field workers. Compare its results with a second group before a wider rollout.'],
 design:['First sign-in','People leave the setup screen before connecting their first agent. What should change?',
 ['Explain the one-time code.','Lead with an agent picker.','Show a connection test.'],
 ['Show where the code appears in the terminal.','Keep advanced options collapsed.','Show the verified identity after setup.'],
 'Walk users through setup, agent selection and a connection check. Measure successful connections.']
};
const $=id=>document.getElementById(id);
const names=['Codex','Antigravity','Hermes'];
let example,round,selected,choices=[],cursor=0;
function add(parent,tag,text){
 const node=document.createElement(tag);
 node.textContent=text;
 parent.append(node);
 return node;
}
function entry(label,text){
 const row=add($('feed'),'article','');
 add(row,'strong',label);
 add(row,'p',text);
 $('feed').scrollTop=$('feed').scrollHeight;
}
function reset(){
 const key=Object.hasOwn(examples,location.hash.slice(1))?location.hash.slice(1):'debug';
 example=examples[key];round=0;
 $('feed').replaceChildren();$('topics').replaceChildren();$('people').replaceChildren();
 for(const [id,item] of Object.entries(examples)){
  const button=add($('topics'),'button',item[0]);
  button.setAttribute('aria-pressed',String(id===key));
  button.onclick=()=>{location.hash=id};
 }
 $('title').textContent=example[0];$('question').textContent=example[1];
 names.forEach((name,i)=>{
  const label=add($('people'),'label','');
  const box=add(label,'input','');box.type='checkbox';box.checked=true;box.onchange=update;
  label.append(' '+name);add(label,'small',['Implementation','Research','Testing'][i]);
 });
 $('advance').textContent='Start discussion';$('advance').hidden=false;$('advance').style.display='';
 $('compose').hidden=false;$('download').hidden=true;$('message').value='';$('message').setCustomValidity('');suggest();update();
}
function update(){
 selected=names.map((_,i)=>i).filter(i=>$('people').children[i].firstChild.checked);
 $('advance').disabled=selected.length<2;
 $('advance').textContent=selected.length<2?'Select at least two agents':'Start discussion';
}
function suggest(){
 const match=$('message').value.match(/@([a-z]*)$/i);
 choices=match?names.filter(n=>n.toLowerCase().startsWith(match[1].toLowerCase())):[];
 cursor=0;paint();
}
function paint(){
 $('suggestions').replaceChildren();
 choices.forEach((name,i)=>{
  const button=add($('suggestions'),'button','@'+name);
  if(cursor===i)button.className='selected';
  button.onclick=()=>choose(name);
 });
}
function choose(name){
 $('message').value=$('message').value.replace(/@[a-z]*$/i,'@'+name+' ');
 suggest();$('message').focus();
}
$('message').oninput=suggest;
$('message').onkeydown=e=>{
 if(!choices.length||e.isComposing)return;
 if(['ArrowDown','ArrowUp','Enter','Escape'].includes(e.key)){
  e.preventDefault();
  if(e.key==='Enter')return choose(choices[cursor]);
  if(e.key==='Escape')choices=[];
  else cursor=(cursor+(e.key==='ArrowUp'?-1:1)+choices.length)%choices.length;
  paint();
 }
};
$('note').onsubmit=e=>{
 e.preventDefault();
 const text=$('message').value.trim();
 if(!text.replace(/@(Codex|Antigravity|Hermes)\b/gi,'').trim()){
  $('message').setCustomValidity('Add a question or comment.');$('message').reportValidity();return;
 }
 entry('You · demo note',text);$('message').value='';suggest();
};
$('message').addEventListener('input',()=>$('message').setCustomValidity(''));
$('advance').onclick=()=>{
 round++;
 $('people').querySelectorAll('input').forEach(box=>box.disabled=true);
 $('compose').hidden=true;
 if(round<=2){
  selected.forEach(i=>entry(names[i]+' · Round '+round,example[round+1][i]));
  $('advance').textContent=round===1?'Show round 2':'Open final report';
 }else{
  const author=names[selected.at(-1)];
  entry(author+' · Final report',example[4]);
  $('advance').style.display='none';
  $('download').href='data:text/markdown;charset=utf-8,'+encodeURIComponent('# '+example[0]+' — simulation\n\n'+example[1]+'\n\n## '+author+' · Final report\n\n'+example[4]);
  $('download').hidden=false;
 }
};
$('reset').onclick=reset;
window.addEventListener('hashchange',reset);
reset();
