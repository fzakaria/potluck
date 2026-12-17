# The pages. Each one's foot shows the path in the store that the page is
# served from, which only the build can know.
{ pkgs }:
pkgs.runCommand "potluck-site"
  {
    nativeBuildInputs = [
      pkgs.nodejs
      pkgs.resvg
    ];
  }
  ''
    node --test ${../site}/tests/*.test.js
    cp -r ${../site} $out
    chmod -R u+w $out
    rm -r $out/tests

    # Link previews are pictures of one size, and have no SVG.
    resvg --skip-system-fonts --use-fonts-dir ${pkgs.inter}/share/fonts $out/preview.svg $out/preview.png
    rm $out/preview.svg

    substituteInPlace $out/*.html --subst-var out
  ''
