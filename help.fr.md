# cim — aide-mémoire

Touches par défaut ; toutes se changent dans **Réglages → Raccourcis clavier**. Survoler un bouton affiche sa touche.

## Clavier

| Touche | Action |
|---|---|
| Tab / G / U / B | Changer de vue / Grille / Unique / A-B |
| ← → | Média précédent / suivant |
| 1 2 3 ' 5 | Choisir le média 1–5 |
| D / F | Image précédente / suivante |
| Ctrl+D / Ctrl+F | Reculer / avancer du **Pas** |
| I / P | Début / fin de boucle à cette image |
| Espace | Lire / pause |
| + / − / Ctrl+S | Zoom avant / arrière / 100 % |
| O / W | Ouvrir des fichiers / charger toutes les images |
| R / Ctrl+R | Recharger le média sélectionné / tous les médias |
| T | Masquer le média sélectionné |
| C | Ajouter un panneau de calcul |
| A | Masquer toute l'interface (plein écran) |
| M | Afficher / masquer la superposition du média |
| Ctrl+T | Loupe |
| Ctrl+Shift+1 … 9 | Appliquer le profil 1–9 au média sélectionné (1 = Basique) |
| H | Outil Déplacer |
| K | Épingler le pixel sous le curseur |
| J / Z / Q / V / E / X | Fenêtre Sonde / DAI / Médias / Transformations / Export / Réglages |
| Ctrl+E | Fenêtre Commande |
| Ctrl+Maj+C | Copier la commande de vue (rouvre cette vue) |
| Ctrl+C | Avec la Pipette : copier la valeur de chaque média (tabulations) |
| Échap | Fermer les fenêtres flottantes ; sans fenêtre ouverte, effacer la zone et la ligne |

## Souris sur un panneau

| Geste | Action |
|---|---|
| Molette / Maj+molette | Zoom autour du curseur / plus rapide |
| Ctrl+molette / Ctrl+Maj+molette | Image par image / par **Pas** |
| Alt+molette | Taille du carré de la Pipette ±1 px |
| Glisser (gauche) | L'action de l'outil : déplacer, tracer la zone ou la ligne |
| Clic gauche | Activer le panneau (cible des touches et des fenêtres) |
| Ctrl+glisser | Déplacer le panneau dans une autre case de la grille |
| Alt+glisser | Tourner le panneau |
| Glisser (droit) | Tracer la zone de statistiques |
| Clic droit sur la zone | Son menu : **LUT sur cette zone** (coins en crochets tant qu'elle est active), supprimer |
| Maj+glisser droit | Tracer la ligne de profil (près d'un bout : le déplacer ; du milieu : déplacer la ligne) |
| Ctrl+clic droit | Épingler le pixel (comme K) |
| Double-clic sur le nom du panneau | Le renommer |

- Avec l'outil Zone ou Ligne, un clic hors d'elles les efface toutes deux.
- Sans **Garder ouvert** (épingle en bas), la barre d'outils se cache sur le bord gauche.
- Sur un panneau **Surface** : glisser tourne, Maj+glisser déplace, double-clic hors de la surface réinitialise.

## Fenêtres

| Geste | Action |
|---|---|
| Bouton de placement (en-tête) | Placer la fenêtre dans une case de la grille / la remettre en fenêtre |
| **Ctrl**+glisser le titre | L'ancrer au bord droit, haut ou bas ; la vue montre le résultat |
| Lâcher sur un côté occupé | Le partager (avant / après, selon la moitié visée) |
| Glisser la jointure | Élargir le côté, ou le partager entre deux fenêtres |
| **Ctrl**+glisser une fenêtre ancrée | La détacher : vers un autre côté, ou lâcher sans Ctrl pour la laisser flotter |

- Sans Ctrl, une fenêtre ancrée ne bouge pas : clics et glissés sont les siens.
- Le bord gauche n'ancre jamais (côté de la barre d'outils).
- **DAI** et **Sonde** sont des fenêtres du système (elles vont sur un autre écran). Elles s'ancrent de la même façon.
- L'ancrage des fenêtres est gardé d'un lancement à l'autre.
- Fenêtre **Médias** : jusqu'à 10 médias, puis elle défile. Glisser son bord bas pour changer cela ; double-cliquer le bord pour revenir.

## Graphes (Sonde, DAI)

| Geste | Action |
|---|---|
| Molette | Zoom de l'axe x autour du curseur |
| Molette sur les valeurs d'une courbe DAI | Zoom des valeurs de cette courbe |
| Glisser | Déplacer |
| Glisser droit / Maj+glisser | Zoom sur la sélection |
| Clic | Aller à cette image |
| Glisser une poignée ⠿ | Réordonner les courbes (DAI) / lignes (Médias) |
| Glisser une ligne pointillée | Déplacer une limite du filtre DAI |
| Réinitialiser le graphe | Tout revoir |

## Fenêtre Sonde

- Chaque zone, ligne ou pixel épinglé tracé est une nouvelle **sonde** numérotée, listée en haut et étiquetée sur les images. Cliquez une ligne de la liste, une étiquette ou la sonde elle-même sur une image pour la sélectionner ; double-cliquez une ligne pour la renommer ; son œil la masque / l'affiche, sa croix la supprime. Clic droit sur une sonde (ligne, étiquette ou forme) : **Renommer**, **Masquer**, **Discuter avec l'agent** (fenêtre Agent), **Supprimer**. **Suppr** / **Retour arrière** / **Échap** supprime la sonde sélectionnée et sélectionne la dernière restante, pour supprimer la suivante en recommençant. Une nouvelle sonde prend le plus petit numéro libre.
- **Image** : toutes les sondes du type de la sélectionnée dans cette image (valeurs des épingles, histogrammes des zones, profils des lignes). **Dans le temps** : toutes les sondes en valeurs brutes. Les deux sur un seul graphe — choisissez la **Couleur** (par média ou par sonde), et la **Statistique** dans le temps. Un contour sur l'image est tracé comme sa courbe.
- Légende (une ligne par média, les valeurs de la sonde sélectionnée) : cliquez un média pour masquer / afficher ses courbes, **Tous** pour toutes les réafficher.
- La Pipette épingle le pixel cliqué (une nouvelle sonde) ; une épingle reste sur son pixel de l'image à chaque image.
- Avec Déplacer, glissez une ligne (ou tout près) pour la déplacer ; sa longueur s'affiche tant que le pointeur est dessus.
- Avec une extension qui mesure : **Mesure** (Image) montre ses valeurs dans la légende, et sa courbe ; dans le temps, ses valeurs sont listées à côté des statistiques.
- Légende : survoler une ligne fait ressortir ses courbes. La référence des Δ est le média sélectionné.

## Fenêtre DAI

- Clic sur une colonne : aperçu. **Ctrl+clic** ou double-clic : l'épingler (colonne du tableau et courbe).
- **Filtre** (bord droit) : une condition par colonne épinglée ; Lire / Suiv. / Préc. ne s'arrêtent que sur les images qui passent. Le bouton **Filtre** de la barre des images le coupe sans le perdre.
- Les colonnes de texte sont tracées en catégories ; les valeurs « vides » (`NONE`, `0`, `FALSE`…) en bas.
- **Temps** : la colonne qui donne le temps de chaque image, son unité, et un **Décalage** en secondes qui s'y ajoute, pour aligner deux horloges (voir la barre des images).
- `~` devant une valeur : une extension l'a déduite des lignes voisines, elle n'a pas été enregistrée pour cette image.

## Fenêtre Calques

- Formes dessinées sur les médias — boîtes, polygones, lignes, points et leurs vecteurs, squelettes, étiquettes d'image ; annotations, sortie d'un algorithme, marques d'un agent — lues dans des fichiers csv ou JSON (`--layer`, ou le **+** d'un média dans la fenêtre : **Fichier…** / **Dossier…** ; un dossier contient un csv par image, par nom ; une liste `.txt` de csv va avec la liste `.txt` des médias ligne à ligne, dans l'ordre, quels que soient les noms). Survolez un élément sur l'image pour voir toute sa ligne.
- Quatre sections, chacune se repliant par son titre (Affichage et Opacité sont repliées au départ). **Calques** : chaque média et ses calques, chacun avec son type (survol : les éléments de chaque type), son nombre d'éléments, un œil qui l'affiche / le masque et, au survol, une croix qui le retire. Un clic sélectionne un calque.
- **Affichage** : **Couleur** par classe, identifiant d'objet ou calque (chaque fichier sa couleur : vérité terrain et prédictions distinguées sur une même image) ; **Score min.** masque les scores faibles (les éléments sans score restent ; inactif tant qu'aucun calque n'a de score) ; **Étiquette** : ce que montre l'étiquette de chaque élément — classe, score, identifiant d'objet (si les fichiers en ont un), et les colonnes des fichiers via **Colonne** (conservé d'une session à l'autre). Dessous, le type du calque sélectionné : l'**Épaisseur** d'un contour (boîtes, polygones, lignes) ou la **Taille des points** (points, squelettes), et l'**Échelle des vecteurs** d'un calque de points — la même pour tous les calques de ce type.
- **Opacité** : un curseur par calque ; **Rétablir** remet tous les calques à pleine opacité.
- **Classes** : **Ontologie** nomme les identifiants de classe, **Correspondance** regroupe les classes (un csv chacune : identifiant et nom, ou classe et groupe ; **Charger…**) ; **Par** choisit Id, Nom ou Correspondance (Id seulement si les fichiers ont une colonne de classe). Puis les classes des calques, par nombre ou A-Z, avec un filtre : l'œil de chaque classe l'affiche / la masque sur tous les médias ; **Toutes** / **Aucune** agissent sur les classes listées.
- Le survol ne montre que l'élément du dessus, avec sa ligne (sans les coordonnées). **L** ouvre / ferme la fenêtre.
- `-r` en ligne de commande montre le dernier média une fois par calque (`cim seq.tif -r --layer gt.csv --layer pred.csv` : deux panneaux, un calque chacun), ou `-r 3` dans trois panneaux ; les images sont décodées une fois.
- Un document JSON d'annotations (groupes d'annotations ; boîtes, boîtes orientées, polygones, points clés, squelettes, étiquettes d'image) s'ouvre en un calque par groupe, `doc.json#groupe` ; les problèmes signalés et les segments temporels ne sont pas dessinés.
- Un fichier de calque réécrit sur le disque (un algorithme relancé) est relu de lui-même.
- Un export dessine les calques affichés, comme à l'écran, sur chaque image exportée.

## Fenêtre Agent

- S'ouvre par le bouton **Agent** du rail ou **Ctrl+A**, présents seulement tant qu'un agent est connecté ; un message sous la barre d'outils le signale à la première connexion. **L'agent travaille**, au-dessus du champ de message, s'affiche pendant qu'il réfléchit ou agit. Écrivez à l'agent depuis cim : **Général** porte sur la vue ; un clic droit sur une sonde (sa forme, son étiquette ou sa ligne) ou sur une annotation de l'image, puis **Discuter avec l'agent**, ouvre une discussion sur elle, dans son propre onglet.
- Chaque message part avec la vue telle qu'au moment de l'envoi (image, zoom, volet sélectionné) et avec ce dont parle la discussion (la place de la sonde, le calque, la classe et la forme de l'annotation). L'agent répond dans la discussion ; ce qu'il fait dans cim entre-temps s'y affiche en lignes grises.
- **Entrée** envoie, **Maj+Entrée** passe à la ligne. La croix d'un onglet ferme la discussion mais la garde, brouillon compris, jusqu'à la fermeture de cim : le même clic droit la rouvre, en disant combien de messages elle contient. Supprimer une sonde supprime sa discussion.
- Le harnais de l'agent doit venir chercher les messages (avec opencode : `harness/opencode`) ; d'ici là, ils attendent ici.

## Barre des images

| Geste | Action |
|---|---|
| Cliquer / glisser la piste | Aller à une image |
| Glisser `[` ou `]` | Régler la boucle (la lecture et l'export la suivent) |

- **Temps** : dès que deux médias synchronisés ont des temps, ils s'alignent dessus, quelles que soient leurs cadences : la barre compte les images du média à la cadence la plus haute (ou de celui choisi à côté), les autres montrent leur dernière image à cet instant, ou rien avant leur début et après leur fin. Désactivé : par numéro d'image. Les temps d'un média viennent de son DAI (Temps, dans sa fenêtre) ou de son fichier.
- **Enregistré**, à côté du réglage des i/s : lire au rythme de l'enregistrement.

## Courbe de tons (Transformations)

| Geste | Action |
|---|---|
| Clic sur le graphe | Ajouter un point (maintenir pour le glisser) |
| Glisser un point | Le déplacer (les extrémités seulement en largeur) |
| Clic droit sur un point | Le supprimer |

- Modifiée, la ligne d'écrêtage affiche **Manuel** ; **Réinit.** rend la courbe automatique.
- Les réglages s'enregistrent d'eux-mêmes peu après un changement.

## Extensions

- Une extension ajoute un format de fichier, un calque, une façon de trouver et de joindre le DAI, ou une mesure. C'est un dossier, à placer dans `~/.config/cim/plugins/` (Windows : `%APPDATA%\cim\cim\config\plugins\`), trouvé au démarrage suivant.
- Les **Réglages** les listent, avec un interrupteur chacune, et disent pourquoi l'une n'est pas chargée. Une extension s'exécute dans cim : n'installez que celles en qui vous avez confiance.

## Profils (Réglages)

- Un profil garde les réglages de **Visualisation** (sauf la superposition) qui diffèrent de **Basique**, ce avec quoi un média s'ouvre.
- **Gestionnaire** (Réglages > Profils) ouvre la liste à côté : **Nouveau profil** reprend les réglages du média sélectionné, **Mettre à jour depuis la sélection** les remplace.
- **Par défaut** : le profil avec lequel chaque média s'ouvre. **Basique** est intégré et ne peut pas être supprimé.
- Supprimer un profil fait remonter les suivants d'un raccourci.
