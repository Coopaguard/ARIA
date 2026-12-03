import { createApp } from "vue";

import Overview from "./Overview.vue";
import { followLanguage } from "./lib/i18n";
import "./styles/tokens.css";
import "./styles/overview-window.css";
import "./styles/overview.css";

followLanguage();
createApp(Overview).mount("#app");
