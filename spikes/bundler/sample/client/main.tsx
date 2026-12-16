import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import "./style.css";
import styles from "./counter.module.css";

function App() {
  const [count, setCount] = useState(0);
  return <button className={styles.button} onClick={() => setCount(count + 1)}>Clicked {count} times</button>;
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
