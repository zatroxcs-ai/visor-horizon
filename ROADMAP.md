# Roadmap : Minecraft complet en VR sur Horizon

Objectif : la parité avec Visor, c'est-à-dire tout Minecraft jouable dans le casque.

## Fait (v0.1)

- Rendu stéréo OpenXR (DirectX 12), head tracking 6DoF, miroir sur l'écran PC
- Contrôleurs Quest / Index / Vive : marcher, tourner, attaquer, utiliser, sauter, s'accroupir…
- HUD VR : cœurs, armure, faim, air, barre d'objets exacte en solo, icônes du jar
- Avertissements de réglages (`VSYNC`, `FPS`, `DIST`)

## Faisable dans le mod

| Fonction | Comment | Limite |
|---|---|---|
| **Menus du jeu dans le casque** (pause, options, inventaire, coffres, établi, chat) | Le mod capture l'image de la fenêtre du jeu quand un menu est ouvert, l'affiche sur un écran flottant, et la manette sert de souris (pointeur + gâchette = clic) | Copie d'image côté CPU tant qu'un menu est ouvert (coût modéré) |
| **Paramètres VR en jeu** | Les options de `visor.properties` exposées dans les réglages de mods d'Horizon (visibles dans le casque une fois les menus en VR) | — |
| **Fissures quand un bloc se casse** | Hook `block_break_progress_update` + textures `destroy_stage_0..9` du jar, dessinées sur le bloc dans chaque œil | — |
| **Objet tenu dans la main** | L'icône de l'objet tenu dessinée à la place de la manette | Plat, pas en 3D |
| **Objets au sol** | Icônes flottantes à leur position, lue sur le serveur intégré | Solo seulement (ou correctif Horizon, voir plus bas) |
| **Inventaire VR natif** (optionnel une fois les menus en VR) | Panneau 36 cases, pointer/cliquer, `server_move_inventory_stack` | Solo seulement |
| **Marche physique (roomscale)** | Déplacer le joueur quand on marche dans la pièce | — |
| **Gestes** : frapper en balançant la main, manger en portant à la bouche | Vitesse et position des manettes | Le coup part toujours du regard du joueur |

## Bloqué par l'API d'Horizon (à demander à l'équipe)

Les « world views » (le rendu supplémentaire utilisé pour chaque œil) ne dessinent pas tout :

1. **Shaders** : les passes d'un shader pack ne s'appliquent pas aux vues.
2. **Ciel complet** : soleil, lune, étoiles, nuages, météo.
3. **Particules**, **objets au sol** (`translucent_item_quads`), **fissures de blocs** et contour du bloc visé.
4. **Image de l'interface** : un accès à la texture du HUD et des menus (plus propre que la capture de fenêtre).
5. **Rayon de visée libre** (origine + direction) : viser et casser avec la main, pas depuis les yeux.
6. **Lecture des cases d'inventaire côté client** : barre d'objets exacte en multijoueur.

Un mod ne peut pas contourner ces points proprement : il faut une évolution d'Horizon. Ce sont de petites
extensions d'API existantes (les vues dessinent déjà le terrain et les entités).
