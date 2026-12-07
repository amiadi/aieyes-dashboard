import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
// Fonts ship inside the build rather than from Google Fonts, so the dashboard
// renders the same in a network with no internet. Latin subsets only: every
// label the dashboard draws is in them.
import '@fontsource/inter/latin-400.css'
import '@fontsource/inter/latin-600.css'
import '@fontsource/jetbrains-mono/latin-400.css'
import '@fontsource/jetbrains-mono/latin-600.css'
import './index.css'
import App from './App.tsx'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
