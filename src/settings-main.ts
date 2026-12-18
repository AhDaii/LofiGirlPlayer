import { mount } from 'svelte';
import './styles/base.css';
import SettingsApp from './SettingsApp.svelte';

mount(SettingsApp, {
  target: document.getElementById('app')!,
});
