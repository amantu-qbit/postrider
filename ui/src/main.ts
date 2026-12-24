import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';
import { language } from './lib/i18n/i18n.svelte';

const start = () => mount(App, { target: document.getElementById('app')! });
// Nothing is drawn in a language that changes a moment later. English is part of the program, so it starts at once.
const loading = language.start();
if (loading) void loading.finally(start);
else start();
