import { useEffect, useRef, useState } from 'react';
import { ArrowUp, Folder, FolderOpen, House } from 'lucide-react';
import { describe, type Api } from './api';

type Listing = {
  path: string; parent: string | null; next: number | null;
  folders: { name: string; path: string }[];
};

export function FolderPicker({ api, value, onChange, disabled, saved }: {
  api: Api; value: string; onChange: (value: string) => void; disabled?: boolean; saved?: string | null;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [location, navigate] = useState<{path?: string; offset: number}>();
  const [page, setPage] = useState<Listing>();
  const [hidden, showHidden] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (!location) return;
    let live = true;
    api<Listing>('/local/folders', 'POST', location).then(result => {
      if (!live) return;
      setPage(result);
      list.current?.scrollTo(0,0);
    }).catch(e => { if (live) setError(describe(e)); });
    return () => {live = false;};
  },[location, api]);

  function browse(path?: string, offset = 0) {
    setError('');
    setPage(undefined);
    navigate({path, offset});
  }
  const visible = page?.folders.filter(f => hidden || !f.name.startsWith('.'));
  return <div className="folder-picker stack">
    {value && <div className="folder-path" aria-label="Selected project folder">{value}</div>}
    <div className="inline">
      <button type="button" disabled={disabled} onClick={()=>{
        dialog.current?.showModal();
        browse(value || undefined);
      }}><FolderOpen size={16}/>{value ? 'Change folder' : 'Choose folder'}</button>
      {value && value !== saved && <button className="ghost" type="button" disabled={disabled}
        onClick={()=>onChange(saved ?? '')}>{saved ? 'Undo change' : 'Clear selection'}</button>}
    </div>
    <dialog ref={dialog} aria-label="Choose project folder" onKeyDown={e=>e.stopPropagation()}
      onClose={()=>{navigate(undefined);setPage(undefined);}}>
      <div className="stack">
        <h2>Choose project folder</h2>
        <div className="inline">
          <button type="button" onClick={()=>browse()}><House size={16}/>Home</button>
          <button type="button" disabled={!page?.parent} onClick={()=>browse(page?.parent ?? undefined)}><ArrowUp size={16}/>Up</button>
          <label className="show-hidden"><input type="checkbox" checked={hidden} onChange={e=>showHidden(e.target.checked)}/>Show hidden</label>
        </div>
        <div className="folder-path">{page?.path ?? location?.path ?? 'Home'}</div>
        <div className="folder-list" ref={list}>
          {error ? <p role="alert" className="error">{error}</p> : !page ? <p>Loading folders…</p> :
            visible?.length ? visible.map(folder=><button type="button" key={folder.path}
              onClick={()=>browse(folder.path)}><Folder size={17}/>{folder.name}</button>) :
            <p className="muted">No visible subfolders here.</p>}
        </div>
        {page && location && (location.offset > 0 || page.next !== null) && <div className="inline">
          <button type="button" disabled={!location.offset} onClick={()=>browse(page.path, Math.max(0,location.offset-200))}>Previous</button>
          <button type="button" disabled={page.next===null} onClick={()=>browse(page.path,page.next ?? 0)}>Next</button>
        </div>}
        <div className="inline">
          <button type="button" onClick={()=>dialog.current?.close()}>Cancel</button>
          <button type="button" className="primary" disabled={!page} onClick={()=>{
            if (page) onChange(page.path);
            dialog.current?.close();
          }}>Use this folder</button>
        </div>
      </div>
    </dialog>
  </div>;
}

export function NewTopicFolder({api}: {api: Api}) {
  const [path, setPath] = useState('');
  return <div className="stack">
    <strong>Project folder (optional)</strong>
    <small className="muted">Local agents start here when working on this topic. You can also choose a folder later in Manage.</small>
    <FolderPicker api={api} value={path} onChange={setPath}/>
    {path && <input type="hidden" name="path" value={path}/>}
  </div>;
}
