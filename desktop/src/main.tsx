import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import OverlayApp from "./OverlayApp";
import "./index.css";

const isOverlay = window.location.hash === "#overlay";

createRoot(document.getElementById("root")!).render(
  <StrictMode>{isOverlay ? <OverlayApp /> : <App />}</StrictMode>,
);
