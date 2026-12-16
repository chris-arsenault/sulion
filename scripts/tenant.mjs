// Local Sulion control client. Identity is resolved by the server on each call.
// No changes to provider configuration, login, homes, hooks or environment.
import {createConnection} from 'node:net'
import {spawn} from 'node:child_process'
import {realpathSync, readFileSync} from 'node:fs'
import {once} from 'node:events'

export function request(identity, op, fields={}) {
  if (!identity) throw Error('Sulion identity missing')
  return new Promise((resolve,reject)=>{
    const socket=createConnection(process.env.SULION_CORRELATE_SOCK || '/run/sulion/correlate.sock')
    socket.setTimeout(15000,()=>socket.destroy(Error('Sulion timed out')))
    socket.on('error',reject)
    let data=''
    socket.setEncoding('utf8')
    socket.on('data',part=>{
      data+=part
      if(!data.includes('\n'))return
      try {
        const r=JSON.parse(data)
        if(!r.ok) throw Error(r.error)
        resolve(r.data)
      } catch(error) {reject(error)}
      socket.destroy()
    })
    socket.on('close',()=>reject(Error('Sulion tenant control unavailable')))
    socket.write(JSON.stringify({pty_id:identity,control:{command:'tenant',request:{...fields,op}}})+'\n')
  })
}

// A process group makes cancellation cover shell and test descendants. The
// start tick protects restart recovery against a recycled leader PID.
export function processStamp(pid) {
  try {return readFileSync('/proc/'+pid+'/stat','utf8').split(') ').at(-1).split(' ')[19]}
  catch {return null}
}
export function stopGroup({pid,stamp}) {
  if(!Number.isInteger(pid)||pid<2||!stamp) return
  const current=processStamp(pid)
  if(current && current!==stamp)return
  try {process.kill(-pid,'SIGKILL')} catch(e){if(e.code!=='ESRCH')throw e}
}

export async function launch(owner,{member,model,cwd,prompt,onStart,onLine}) {
  // A personal SessionStart hook could claim the UUID before the run binds it.
  if(process.env.SULION_PTY_ID)throw Error('Run autonomous dispatch outside a personal Sulion terminal')
  cwd=realpathSync(cwd)
  const agent=model.startsWith('gpt-')?'codex':'claude'
  const args=agent==='codex'?['exec','--json','--model',model,'-']:
    ['-p','--verbose','--output-format','stream-json','--model',model]
  const {id}=await request(owner,'begin',{member,model,cwd})
  let task, child, output='', status='failed'
  try {
    child=spawn(agent,args,{cwd,detached:true,stdio:'pipe'})
    const ended=once(child,'close')
    task={id,pid:child.pid,stamp:processStamp(child.pid)}
    onStart(task)
    let buffer='', binding, error
    const log=line=>{
      output=(output+line+'\n').slice(-32768)
      onLine(line)
    }
    child.stdout.setEncoding('utf8').on('data',part=>{
      buffer+=part
      const lines=buffer.split('\n')
      buffer=lines.pop()
      for(const line of lines) {
        let event
        try {event=JSON.parse(line)} catch {log(line);continue}
        const session=agent==='claude'?event.session_id:event.thread_id
        if(session&&!binding)binding=request(owner,'bind',{id,session,agent})
          .catch(e=>{error=e;stopGroup(task)})
        log(line)
      }
    })
    child.stderr.setEncoding('utf8').on('data',log)
    child.stdin.on('error',()=>{})
    child.stdin.end(prompt)
    const [code]=await ended
    await binding
    if(error)throw error
    if(!binding)throw Error('Session unidentified. Ingest deferred.')
    if(code!==0)throw Error('Worker stopped or failed')
    status='completed'
    return output
  } finally {
    if(task)stopGroup(task)
    // Older control servers require this field. Keep the log with the caller.
    await request(owner,'finish',{id,status,output:''})
  }
}
