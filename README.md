# Rscan — Scanner de documents Windows en Rust

**Rscan** est une application native Windows légère, rapide et peu gourmande en mémoire, écrite 100 % en **Rust**, dont l'interface reprend le design Fluent de l'application **Scanner Windows** moderne.

## Fonctionnalités

- **Compatibilité imprimantes & scanners Windows** : utilise l'API native Windows `Windows.Devices.Scanners` (WIA 2.0 / Mopria / eSCL / WSD) pour détecter automatiquement les scanners USB, Wi-Fi et réseau sans pilote propriétaire lourd.
- **Interface inspirée du Scanner Windows** :
  - Panneau latéral gauche Fluent (choix du scanner, profils rapides, source Plateau / Chargeur / Recto-verso, type de fichier, mode de couleur, résolution PPP, bouton *Afficher plus* avec taille du papier, luminosité, contraste et dossier de destination).
  - Zone d'aperçu à droite avec **cadre de recadrage interactif à 8 poignées**, grille des tiers, dimensions physiques en millimètres et rotation (±90°).
- **Export multi-formats** :
  - **PDF** (y compris **PDF multi-pages** compact avec encodage JPEG `DCTDecode` direct et dimensions physiques exactes en millimètres/pouces selon les PPP).
  - **JPEG**, **PNG** et **TIFF**.
- **Profils de numérisation rapides** enregistrables et persistés dans `%APPDATA%\Rscan\config.json`.
- **Thème Clair / Sombre automatique** synchronisé en temps réel avec le thème de Windows 10/11 (ou sélectionnable manuellement).
- **Mode test intégré** : un *Scanner virtuel Rscan* est disponible en fin de liste pour tester l'aperçu, le recadrage, la rotation et l'export PDF multi-pages même lorsqu'aucune imprimante n'est allumée.

## Installation (Installateur Windows)

Un installateur complet en français (assistant moderne, raccourci Menu Démarrer, icône sur le Bureau au choix, entrée dans *Applications installées* et désinstallateur propre) est disponible dans :

- `dist\Rscan-Setup-0.1.0.exe`

Pour régénérer l'installateur après modification du code :

```powershell
powershell -ExecutionPolicy Bypass -File .\build_installer.ps1
```

## Compilation et lancement direct

```powershell
powershell -ExecutionPolicy Bypass -File .\build_and_run.ps1
```

L'exécutable autonome optimisé est généré dans `Rscan.exe` (et `target\release\rscan.exe`).

## Raccourcis clavier

- `Ctrl + Entrée` : Lancer la numérisation
- `Ctrl + S` : Enregistrer le document numérisé
