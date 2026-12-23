# G Nexus : rapport de chasse aux bugs (23 décembre 2026)

Base : version 1.3.1. Les corrections sont dans la version 1.3.2.

## En bref

- **Souris** : la cause de la latence est trouvée, mesurée et corrigée. Sur batterie, la souris répond en retard dès
  qu'elle ne bouge plus. G Nexus la croyait perdue et coupait la connexion.
- **Autres bugs** : 17 corrigés, dont plusieurs pouvaient laisser une touche enfoncée ou perdre des réglages.

## La latence de la souris

### Ce qui se passait

Un bouton qui envoie une touche (comme ton mute) est coupé dans la souris : c'est G Nexus qui reçoit l'appui et
envoie la touche. Si G Nexus ne suit plus la souris, le bouton est muet.

1. Sur batterie, après quelques secondes sans bouger, la souris passe en économie d'énergie. Elle répond encore à
   tout, mais avec 0,5 à 1,5 seconde de retard. Sur alimentation, je ne l'ai jamais vue faire ça.
2. G Nexus n'attendait que 0,4 seconde. Après 3 réponses en retard, soit environ 6 secondes, il fermait la connexion.
3. Il ne cherchait ensuite la souris que toutes les 3 secondes, puis mettait environ 2,2 secondes à rétablir les
   boutons.

Les appuis faits pendant ce temps étaient perdus.

Second problème, plus petit : même connectée, un appui attendait la fin de ce que G Nexus était en train de lire
(batterie, profils, recherche de G HUB).

### Ce qui change

- Une réponse en retard compte comme une réponse : G Nexus ne croit plus la souris endormie.
- La connexion reste ouverte même pendant une vraie veille : un appui est exécuté dès qu'il arrive.
- Un appui passe avant tout le reste, même pendant une lecture.
- Au réveil, les boutons sont rétablis en premier ; l'éclairage et l'affichage viennent après.
- La page Souris affiche « en veille ou éteinte » quand elle ne répond vraiment plus.

### En deux temps

La première version de test (1.3.2-test.1) gardait déjà la connexion, et ta touche mute réagissait tout de suite. Mais
elle prenait encore les retards pour une veille : elle renvoyait tous les réglages toutes les 6 à 8 secondes, et un
bouton gardé enfoncé sans bouger la souris pouvait être relâché tout seul. C'est corrigé dans la 1.3.2-test.2.

## Les autres bugs corrigés

### Touches et boutons

1. Récepteur de la souris débranché, ou recréé après la veille du PC : jamais détecté. Une touche pouvait rester
   enfoncée et la souris était perdue jusqu'au redémarrage de G Nexus.
2. Supprimer le profil souris en cours pendant qu'un bouton était tenu laissait la touche enfoncée.
3. À la fermeture, G Nexus n'attendait pas la fin des macros : une touche pouvait rester enfoncée.
4. Garder « profil suivant » enfoncé pouvait changer de profil une deuxième fois.
5. Si la souris refusait la table des boutons, ils restaient sans effet. G Nexus réessaie maintenant.

### Réglages perdus ou mélangés

6. G13 : une modification suivie d'un changement rapide de profil était perdue, ou écrite dans le mauvais profil.
7. Casque : les réglages d'égaliseur d'un profil pouvaient être enregistrés dans un autre.
8. Après l'import d'une sauvegarde, la souris et le casque gardaient les anciens réglages et pouvaient écraser les
   nouveaux.
9. Une coupure pendant un enregistrement pouvait abîmer un fichier de réglages.
10. Un fichier illisible était remplacé par des réglages vides. Une copie `.illisible` est maintenant gardée.

### Casque, profils et interface

11. Récepteur du casque débranché : jamais détecté. Il l'est maintenant en 3 à 6 secondes environ.
12. Casque : après une erreur, l'indicateur d'erreur restait actif.
13. Fermer la fenêtre pendant un enregistrement de macro laissait la capture du clavier active.
14. « Tester partout » et l'aperçu d'un profil G13 ne s'arrêtaient pas quand la détection des applications n'est
    pas disponible.
15. Une application qui démarre pouvait ne jamais être reconnue, donc son profil ne s'activait pas.
16. Page Souris : le même message d'erreur revenait en boucle.
17. Page Souris sans souris branchée : « ENREGISTREMENT… » restait affiché sans fin.

## Ce qui a été vérifié

| Vérification | Résultat |
|---|---|
| Tests automatiques | 147 réussis, aucun échec (135 avant ; 12 ajoutés). 4 demandent le vrai matériel et n'ont pas été lancés. |
| Compilation et tests sous Linux (GitHub, Ubuntu 22.04) | 156 réussis, aucun échec, 1 non lancé ; AppImage construite. |
| Analyse du code (clippy) | Rien de nouveau : 2 remarques de style dans l'ancienne CLI, à laquelle je n'ai pas touché. |
| Interface dans un navigateur, appareils simulés | Changement rapide de profil, égaliseur et souris en veille : corrects, aucune erreur. |

**Pas vérifié :**

- une vraie veille de la souris, que je n'ai jamais pu observer ;
- le débranchement et l'égaliseur sur ton vrai casque ;
- les corrections sur une vraie machine Linux avec les appareils ;
- l'installation de l'égaliseur sur une autre sortie audio, qui demande les droits administrateur.

## Ce que j'ai vu sans le corriger

- **Touches à double fonction (appui court / appui long)** : sur un appui court, la touche est enfoncée et relâchée
  sans aucune durée. Certains jeux peuvent la rater. Ajouter une courte durée changerait le comportement actuel : à toi
  de voir.
- **Démarrage de G Nexus, ou sortie de veille du PC, avec la souris posée et sur batterie** : elle n'est trouvée
  qu'une fois bougée, en 3 secondes au plus. Un appui fait avant est perdu.
- **Fermer G Nexus pendant que la souris dort** : si elle ne répond pas, elle garde ses boutons coupés jusqu'au
  prochain lancement de G Nexus. C'est noté dans le journal.
- **Linux (KDE)** : si KWin redémarre, le changement automatique de profil s'arrête jusqu'au redémarrage de G Nexus.
- **Égaliseur Windows** : l'installer sur une nouvelle sortie audio ne remet pas l'ancienne dans son état d'origine.

Le détail technique est dans [ARCHITECTURE.md](ARCHITECTURE.md), partie « Veille de la souris et latence des boutons ».
