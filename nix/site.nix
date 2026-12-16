# The pages. Each one's foot shows the path in the
# store that the page is served from, which only the build can know.
{ pkgs }:
pkgs.runCommand "potluck-site" { } ''
  cp -r ${../site} $out
  chmod -R u+w $out
  substituteInPlace $out/*.html --subst-var out
''
