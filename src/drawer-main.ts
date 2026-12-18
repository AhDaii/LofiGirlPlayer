import { mount } from 'svelte';
import './styles/base.css';
import DrawerApp from './DrawerApp.svelte';

mount(DrawerApp, {
  target: document.getElementById('app')!,
});
