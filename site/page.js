'use strict';
const menu = document.querySelector('.menu');
const nav = document.querySelector('#navigation');
function setMenu(open) {
  nav.classList.toggle('open', open);
  menu.setAttribute('aria-expanded', String(open));
}
document.body.classList.add('enhanced');
menu.addEventListener('click', () => {
  const open = !nav.classList.contains('open');
  setMenu(open);
  if (open) nav.querySelector('a').focus({preventScroll:true});
});
document.addEventListener('click', event => {
  if (!menu.contains(event.target)) setMenu(false);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && nav.classList.contains('open')) {
    setMenu(false);
    menu.focus();
  }
});
document.addEventListener('focusin', event => {
  if (!nav.contains(event.target) && event.target !== menu) setMenu(false);
});
const sensor = document.querySelector('.sensor');
const controls = sensor.querySelectorAll('button[data-part]');
for (const button of controls) {
  button.addEventListener('click', () => {
    sensor.dataset.part = button.dataset.part;
    for (const item of controls) item.setAttribute('aria-pressed', String(item === button));
  });
}

const dialog = document.querySelector('dialog');
const fullImage = dialog.querySelector('img');
for (const link of document.querySelectorAll('.screen a, .hardware-photo')) {
  link.addEventListener('click', event => {
    if (!dialog.showModal || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const photo = link.querySelector('img');
    fullImage.src = link.href;
    fullImage.alt = photo.alt;
    dialog.classList.toggle('hardware', link.classList.contains('hardware-photo'));
    dialog.showModal();
  });
}
dialog.querySelector('button').addEventListener('click', () => dialog.close());
dialog.addEventListener('click', event => {
  if (event.target === dialog) dialog.close();
});
