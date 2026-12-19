// SPDX-License-Identifier: GPL-3.0-or-later
// Send a File through Chromium's input pipeline without touching the host clipboard.
module.exports = async function attach(js, wait, mode = 'paste', count = 1, expected = count) {
  const event = await js(`(async()=>{
 const c=new OffscreenCanvas(100,72),ctx=c.getContext('2d')
 ctx.fillStyle='#345681';ctx.fillRect(0,0,100,72)
 ctx.fillStyle='#81caaa';ctx.fillRect(9,45,18,20);ctx.fillRect(39,25,18,40)
 ctx.fillStyle='#ffc377';ctx.fillRect(69,7,18,58)
 const blob=await c.convertToBlob({type:'image/jpeg'})
 const transfer=new DataTransfer()
 for(let i=0;i<${count};i++)transfer.items.add(new File([blob],'image.jpg',{type:blob.type}))
 const opts={bubbles:true,cancelable:true}
 const field=document.querySelector('.compose textarea')
 const mode=${JSON.stringify(mode)}
 if(mode==='choose'){
  const picker=document.querySelector('.compose input[type=file]')
  let clicked=false
  picker.addEventListener('click',e=>{e.preventDefault();clicked=true},{once:true})
  document.querySelector('[aria-label="Attach files"]').click()
  picker.files=transfer.files
  picker.dispatchEvent(new Event('change',opts))
  return clicked
 }
 return !field.dispatchEvent(mode==='paste'?new ClipboardEvent('paste',{...opts,clipboardData:transfer}):new DragEvent('drop',{...opts,dataTransfer:transfer}))
})()`)
  require('node:assert/strict').equal(event, true)
  if (expected > 0)
    await wait(
      "document.querySelectorAll('.compose .files img').length===" +
        expected +
        " && Array.from(document.querySelectorAll('.compose .files img')).every(img=>img.naturalWidth>0)",
    )
}
