# Visor VR pour Horizon

Portage en Rust du mod de réalité virtuelle [Visor](https://github.com/VisorModStudio/Visor)
(Minecraft Java, OpenXR) vers [Horizon](https://playhorizon.dev), la réécriture de Minecraft
Java 26.3 en Rust. C'est un **mod natif** Horizon (`horizon-mod.toml` + crate Rust), compilé par
le launcher Horizon.

> Projet non officiel, sans lien avec Mojang, Microsoft, l'équipe Horizon ni VisorModStudio.

## Ce qui marche (v0.1)

- **Rendu stéréo** dans le casque, une vue du monde par œil, au champ de vision exact de chaque œil
  (frustums asymétriques recadrés).
- **Head tracking 6DoF** : rotation complète (roll compris) et petits déplacements de la tête
  (pencher, se baisser), limités autour du joueur pour ne pas traverser les murs.
- **Contrôleurs** : déplacement analogique au stick, rotation par crans (snap) ou fluide, visée
  au contrôleur (ou à la tête), attaque/utilisation aux gâchettes, saut, accroupi, sprint,
  inventaire, lâcher, changer de main, barre d'objets aux grips, recentrage.
- **Pointeurs** des contrôleurs dessinés dans le monde (avec test de profondeur).
- **HUD VR** : cœurs (et cœurs d'absorption), armure, faim, air sous l'eau, barre d'objets avec
  la case sélectionnée et les quantités, main secondaire. Panneau flottant sous le regard (il suit
  la tête quand on tourne) ou au poignet gauche (`hud=wrist`).
- **Inventaire VR** (solo) : approche la main gauche de ta tête (ou appuie sur Y) et l'inventaire
  apparaît en flottant devant toi : armure, main secondaire, 27 cases, barre d'objets et **craft
  2x2**. Main droite (rayon laser) :
  - **grip** : attrape l'objet visé, relâche le grip sur une autre case pour l'y poser (échange) ;
  - **gâchette** : prend l'objet, puis gâchette sur une autre case pour le poser ;
  - **craft** : pose des objets dans les 4 cases de craft (chaque case prend un objet de la case
    d'inventaire d'où il vient), puis gâchette ou grip sur le résultat pour fabriquer.
  Même geste (ou Y) pour refermer. En multijoueur, le geste ouvre l'inventaire du jeu.
- **Menu VR** (bouton menu gauche, appui court) : Reprendre, Inventaire, **Paramètres VR**
  (rotation, vitesse, visée, marche, main, HUD, échelle, pointeurs, miroir : changés dans le casque
  et sauvegardés), Recentrer, et Menu du jeu (options, sauvegarder et quitter).
- **Menus flottants** : pause, options, coffres, établi, four, chat… flottent devant toi, sans le
  monde derrière. La manette principale sert de souris : tu pointes (rayon laser), gâchette =
  clic gauche, gâchette secondaire = clic droit, stick droit haut/bas = défiler.
- **Miroir** : la fenêtre du PC montre ce que voit le casque.
- Profils de bindings : Meta Quest (Touch), Valve Index, HTC Vive, contrôleur générique Khronos.

## Pas encore (limites connues)

- Les menus sont une **capture de la fenêtre du jeu** (l'API d'Horizon n'expose pas encore
  l'image de l'interface) : ils n'apparaissent qu'une fois dans un monde, pas sur l'écran titre.
  Taper du texte (chat, panneaux) demande le clavier du PC.
- La barre d'objets du HUD VR est exacte en **solo** (lue sur le serveur intégré). Sur un serveur
  distant, l'API client ne lit pas chaque case : le mod apprend l'objet d'une case quand elle est
  sélectionnée. Les icônes viennent du jar de ton Minecraft 26.3 (option `minecraft_jar` si
  introuvable).
- **Objets au sol invisibles dans le casque** : les vues supplémentaires d'Horizon ne dessinent que
  les entités de base, pas les objets lâchés (dessinés dans une autre passe).
- Pas de marche physique « roomscale » : on se déplace au stick, la tête ne fait que pencher.
- La visée part des yeux du joueur dans la direction du contrôleur (pas de la main elle-même).
- Pas de bras ni de mains modélisés, pas de ciel/nuages/particules dans les vues des yeux (limite
  des « world views » d'Horizon).
- Uniquement **DirectX 12** (le casque est branché sur le GPU du jeu via `XR_KHR_D3D12_enable`).

## Prérequis

1. Le **launcher Horizon** avec l'instance à jour.
2. Un **runtime OpenXR** actif : SteamVR, Meta Horizon Link, Virtual Desktop (VDXR)…
3. Dans Horizon : *Options → Video Settings → Advanced → Graphics API* = **DirectX 12**, puis
   redémarrer le jeu (ou lancer avec la variable `HORIZON_GRAPHICS_API=dx12`).
4. Conseillé : désactiver la VSync et la limite d'images d'Horizon, c'est le casque qui cadence
   les images.

## Performance (latence)

Chaque œil redessine le monde : le jeu dessine 3 fois par image (PC + 2 yeux). Réglages conseillés
dans *Options → Video Settings* :

- **VSync : OFF**. Avec la VSync, chaque image attend le rafraîchissement de l'écran du PC avant
  d'aller au casque (latence et saccades).
- **Max Framerate : Unlimited**. C'est le casque qui cadence les images.
- **Render Distance : 12 à 16**. Le coût est multiplié par trois.
- *Inactivity FPS Limit* : **Minimized**. Avec « AFK », le jeu se bride quand clavier et souris ne
  bougent pas, ce qui arrive en VR.
- Si besoin : `resolution_scale=0.8` dans `config/visor.properties`, et la *Resolution Scale*
  d'Horizon plus basse (elle ne touche que la fenêtre PC).

Le HUD VR affiche en orange `VSYNC`, `FPS` ou `DIST` quand un de ces réglages pose problème.

## Installation

Dans le launcher : **Mods → Ajouter un mod natif depuis GitHub**, coller l'URL de ce dépôt (ou
d'une release / d'un commit), puis **Build** et **Jouer**. Le launcher demande d'autoriser le code
natif et la compilation des dépendances (`openxr`, `openxr-sys` a un `build.rs` inactif sans la
feature `static`).

En ligne de commande :

```sh
horizon-launcher native-build CHEMIN/VERS/visor-horizon --trust-native-code
```

### Épingler la version d'Horizon

Les mixins lient un mod natif à **un build exact** d'Horizon : `[native] horizon` dans
`horizon-mod.toml` doit contenir le commit complet (40 caractères) du build de ton instance.
Pour le mettre à jour :

```sh
cargo horizon-mod update --horizon nightly-AAAA-MM-JJ   # ou le sha complet
```

Ensuite revérifier les deux cibles de mixins (`horizon_mod_render::render::world_views` et
`world_view_drawn`) dans les sources de ce build.

## Utilisation

Lance une partie (solo ou serveur) avec le casque branché : la session VR démarre dès que le
monde est affiché. Mets le casque, **regarde devant toi et appuie sur recentrer** (bouton menu
gauche sur Quest) pour aligner ta position.

| Action | Quest (Touch) | Index | Vive |
|---|---|---|---|
| Marcher | stick gauche | stick gauche | pavé gauche |
| Tourner | stick droit ← → | stick droit | pavé droit |
| Attaquer / casser | gâchette droite | gâchette droite | gâchette droite |
| Utiliser / poser | gâchette gauche | gâchette gauche | gâchette gauche |
| Sauter | A | A droit | clic pavé droit |
| S'accroupir | B | B droit | clic pavé gauche |
| Sprint | clic stick gauche | clic stick gauche | — |
| Inventaire VR | Y, ou main gauche vers la tête | B gauche, ou main vers la tête | menu droit, ou main vers la tête |
| Lâcher l'objet | X | A gauche | — |
| Changer de main | clic stick droit | clic stick droit | — |
| Objet suivant / précédent | grip droit / gauche | grip droit / gauche | grip droit / gauche |
| Menu VR / retour d'un menu | menu gauche (appui court) | pression pavé gauche | menu gauche |
| Recentrer | menu gauche (appui long) | pression pavé gauche (long) | menu gauche (long) |
| *Dans un menu* : cliquer | gâchette droite / gauche | gâchettes | gâchettes |
| *Dans un menu* : défiler | stick droit haut/bas | stick droit | pavé droit |
| *Dans un menu* : fermer | Y ou menu gauche | B gauche | menu droit |

`left_handed=true` inverse les rôles des mains.

## Configuration

`config/visor.properties` dans le dossier du jeu, créé au premier lancement :

| Clé | Défaut | Rôle |
|---|---|---|
| `snap_turn_degrees` | `30` | degrés par cran ; `0` = rotation fluide |
| `smooth_turn_speed` | `120` | degrés/s en rotation fluide |
| `aim` | `controller` | viser avec `controller` ou `head` |
| `move_relative` | `head` | marcher selon `head` ou `controller` (main secondaire) |
| `left_handed` | `false` | gaucher |
| `world_scale` | `1.0` | blocs par mètre de mouvement réel |
| `resolution_scale` | `1.0` | échelle de la résolution par œil |
| `max_lean` | `0.6` | distance max de la tête au joueur (blocs) |
| `show_controllers` | `true` | dessiner les pointeurs |
| `mirror_to_desktop` | `true` | la fenêtre PC montre la vue du casque |
| `hud` | `view` | HUD VR : `view` (sous le regard), `wrist` (poignet gauche) ou `off` |
| `minecraft_jar` | — | chemin de `26.3.jar` pour les icônes, si introuvable |
| `openxr_loader` | — | chemin de `openxr_loader.dll` si introuvable |

Le loader OpenXR est cherché à côté du jeu, dans le `PATH`, puis dans SteamVR.

## Comment ça marche

- `src/vr.rs` : session OpenXR sur le `ID3D12Device` et la file de commandes **du jeu**, boucle de
  frames (`render_frame_pre` → attendre/commencer la frame du casque ; `flip_frame` → libérer les
  images et terminer la frame), placement de la tête et des mains dans le monde.
- `src/mixins/world_views.rs` : mixin HEAD sur `horizon_mod_render::render::world_views`, demande
  une vue du monde par œil (position, yaw/pitch/roll, FOV).
- `src/mixins/world_view_drawn.rs` : mixin HEAD sur `world_view_drawn`, dessine les pointeurs puis
  recopie l'image de chaque œil dans l'image de swapchain OpenXR, dans l'encodeur de la frame du
  jeu. Ce code GPU vit dans les mixins car ce sont eux qui voient le `wgpu` du jeu ; la crate du
  mod ne lui passe que des valeurs simples.
- `src/input.rs` : actions et bindings OpenXR ; `src/lib.rs` les applique au jeu via les hooks
  (`movement_input`, `client_tick_pre` → `set_local_rotation`, `set_mapping_down`, `click_mapping`).
- `src/math.rs` : conversions entre l'espace OpenXR et les angles de Minecraft (testées).

## Licence

[MPL-2.0](LICENSE), comme Visor. Inspiré de Visor (VisorModStudio, commit
`4604794e9638d152440d72da60d2ce8317a8d1e6`) ; le code est réécrit pour Horizon, rien n'est copié
du code Java.
