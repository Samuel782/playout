import { mount } from "svelte";
import App from "./App.svelte";
import Launcher from "./Launcher.svelte";
import { inLauncher } from "./lib/tauri";
import "./app.css";

export default mount(inLauncher ? Launcher : App, { target: document.getElementById("app")! });
