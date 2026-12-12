import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

const container = document.getElementById("root");
if (!container) throw new Error("The OpenLens page is missing its application root.");

createRoot(container).render(<App />);
