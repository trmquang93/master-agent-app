var groups={},order=[],left={consent:0,captcha:0,other:0},radios={};
[].forEach.call(all,function(e,k){var t=kindOf(e);
if(/^(hidden|submit|button|image|reset)$/.test(t)||!shown(e))return;
if(captcha(e)){left.captcha++;return}
if(consent(e)){if(!e.checked)left.consent++;return}
if(e.disabled||e.readOnly)return;
if(/^(file|range|color|select-multiple|search)$/.test(t)){if(t!=='search')left.other++;return}
var g=e.form?[].indexOf.call(document.forms,e.form):-1;
if(!groups[g]){groups[g]=[];order.push(g)}
if(t==='radio'){var key=g+'/'+(e.name||k),r=radios[key];var opt=named(e)||flat(e.value);
if(!r){var fs=e.closest('fieldset'),lg=fs&&fs.querySelector('legend');r=radios[key]={k:k,ks:[],sigs:[],type:'radio',label:lg?txt(lg):flat(e.name),name:flat(e.name),options:[],value:'',required:false,to:sends(e)};groups[g].push(r)}
r.ks.push(k);r.sigs.push(sig(e));r.options.push(opt);if(e.checked)r.value=String(r.options.length-1);if(e.required)r.required=true;return}
var f={k:k,ks:[k],sigs:[sig(e)],type:t,label:named(e),name:flat(e.name||e.id),options:[],value:'',required:!!e.required,to:sends(e),secret:hush(e)};
if(t==='select'){f.options=[].slice.call(e.options,0,300).map(function(o){return flat(o.text)});f.value=e.selectedIndex>=0&&e.selectedIndex<300?String(e.selectedIndex):''}
else if(t==='checkbox')f.value=e.checked?'1':'0';
else if(!f.secret)f.value=String(e.value).slice(0,2000);
groups[g].push(f)});
[].forEach.call(document.querySelectorAll('iframe'),function(x){if(vis(x)&&/recaptcha\/api2\/anchor|hcaptcha\.com|challenges\.cloudflare|arkoselabs/i.test(x.src||''))left.captcha++});
var best=null;order.forEach(function(g){var fm=g>=0?document.forms[g]:null;if(fm&&fm.getAttribute('role')==='search')return;if(best===null||groups[g].length>groups[best].length)best=g});
var fields=best===null?[]:groups[best];
order.forEach(function(g){if(g!==best)left.other+=groups[g].length});
var f=best!==null&&best>=0?document.forms[best]:null;
