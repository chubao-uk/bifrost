const menu=document.getElementById('menu');
menu.onclick=()=>menu.setAttribute('aria-expanded',String(document.querySelector('nav').classList.toggle('open')));
const docs=document.querySelector('.manual details');
if(docs&&matchMedia('(max-width:860px)').matches)docs.open=false;
const dialog=document.querySelector('dialog');
if(dialog){
 const cards=[...document.querySelectorAll('.gallery section')];
 for(const card of cards){
  const img=card.querySelector('img');
  card.querySelector('button').onclick=()=>{
   dialog.querySelector('img').src=img.src;
   dialog.querySelector('img').alt=img.alt;
   dialog.showModal();
  };
 }
 dialog.querySelector('button').onclick=()=>dialog.close();
 for(const filter of document.querySelectorAll('.filters button')){
  filter.onclick=()=>{
   for(const f of filter.parentElement.children)f.setAttribute('aria-pressed',String(f===filter));
   for(const card of cards)card.hidden=filter.textContent!=='All'&&filter.textContent!==card.dataset.group;
  };
 }
}
