# The mock-up of a potluck's page. The page's foot shows the path in the
# store that the page was served from, which only the build can know.
{ pkgs }:
pkgs.runCommand "potluck-site" { } ''
  cp -r ${../site} $out
  chmod -R u+w $out
  substituteInPlace $out/index.html --subst-var out
''
