//! Page scripts. Every value inside them is a JSON string or a number.
use alfred_core::Res;

/// Numbers every visible control (data-alfred) so a step can name one; returns page state as JSON.
pub(crate) const SNAPSHOT: &str = r#"(()=>{
const q='a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=checkbox],[role=combobox],[role=searchbox],[contenteditable=true],[onclick]';
const vis=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>1&&r.height>1&&s.visibility!=='hidden'&&s.display!=='none'};
const inView=e=>{const r=e.getBoundingClientRect();return r.bottom>0&&r.top<innerHeight};
document.querySelectorAll('[data-alfred]').forEach(e=>e.removeAttribute('data-alfred'));
let els=[...document.querySelectorAll(q)].filter(vis);
els=els.filter(inView).concat(els.filter(e=>!inView(e))).slice(0,180);
const lab=e=>(e.getAttribute('aria-label')||e.innerText||(e.type==='password'?'':e.value)||e.placeholder||e.title||e.alt||e.name||'').trim().replace(/\s+/g,' ').slice(0,90);
const out=els.map((e,i)=>{e.setAttribute('data-alfred',i);const t=e.tagName.toLowerCase();
 return i+' '+t+(e.type&&t==='input'?'['+e.type+']':'')+' "'+lab(e)+'"'+(e.href?' -> '+(e.href.baseVal??e.href).slice(0,90):'')});
const text=(document.body?document.body.innerText:'').replace(/\n{2,}/g,'\n');
return JSON.stringify({url:location.href,title:document.title,
 text:text.slice(0,3500),parts:Math.ceil(text.length/3500),controls:out},
 (k,v)=>typeof v==='string'?v.replace(/\p{Cs}/gu,''):v); // half an emoji, cut by a slice, is not valid JSON
})()"#;

/// Part `n` (from 1) of the text SNAPSHOT starts; "" past the end.
pub(crate) fn text_part(n: usize) -> String {
    let from = n.saturating_sub(1).saturating_mul(3500);
    format!(
        r"(document.body?document.body.innerText:'').replace(/\n{{2,}}/g,'\n').slice({from},{}).replace(/\p{{Cs}}/gu,'')",
        from.saturating_add(3500)
    )
}

/// JS expression for a control: a snapshot number, a CSS selector, or visible text.
fn element(target: &str) -> Res<String> {
    let s = serde_json::to_string(target)?;
    Ok(format!(
        r#"(()=>{{const r={s};let e=/^\d+$/.test(r)?document.querySelector('[data-alfred="'+r+'"]'):null;
if(!e){{try{{e=document.querySelector(r)}}catch(_){{}}}}
if(!e){{const l=r.toLowerCase(),c=[...document.querySelectorAll('a,button,input,textarea,select,[role],label,summary,[onclick]')].filter(x=>x.offsetParent!==null);
const t=x=>(x.getAttribute('aria-label')||x.innerText||(x.type==='password'?'':x.value)||x.placeholder||x.title||'').trim().toLowerCase();
e=c.find(x=>t(x)===l)||(/^\d+$/.test(r)?null:c.find(x=>t(x).includes(l)));}}
return e}})()"#
    ))
}

pub(crate) fn click(target: &str) -> Res<String> {
    let el = element(target)?;
    Ok(format!(
        "(()=>{{const e={el};if(!e)return 'none';e.scrollIntoView({{block:'center'}});e.focus();e.click();\
         return (e.innerText||(e.type==='password'?'':e.value)||e.getAttribute('aria-label')||e.tagName)\
         .trim().slice(0,60)}})()"
    ))
}

/// Fills a field the way a person would (React and co. see the change); `submit` sends its form.
/// Text that matches a <label> means its field (`control`), not the label.
pub(crate) fn type_text(target: &str, text: &str, submit: bool) -> Res<String> {
    let el = if target.is_empty() {
        "(document.activeElement&&document.activeElement!==document.body?document.activeElement:\
         document.querySelector('input[type=search],input[type=text],input:not([type]),textarea'))"
            .to_owned()
    } else {
        element(target)?
    };
    let v = serde_json::to_string(text)?;
    Ok(format!(
        r#"(()=>{{const f={el},e=f&&f.control||f;if(!e)return 'none';if(e.type==='password')return 'password';
let v={v};if(e.tagName==='SELECT'){{const w=v.trim().toLowerCase(),o=[...e.options].find(o=>o.text.trim().toLowerCase()===w||o.value.toLowerCase()===w);
if(!o)return 'no option';v=o.value}}
e.scrollIntoView({{block:'center'}});e.focus();
if(e.isContentEditable){{e.textContent=v}}else{{const d=Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e),'value');
d&&d.set?d.set.call(e,v):(e.value=v)}}
e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}));
if({submit}){{if(e.form){{e.form.requestSubmit?e.form.requestSubmit():e.form.submit()}}
else{{for(const t of ['keydown','keypress','keyup'])e.dispatchEvent(new KeyboardEvent(t,{{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true}}))}}}}
return 'ok'}})()"#
    ))
}
