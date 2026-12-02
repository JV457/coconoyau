@echo off
rem Publie une version de CocoNoyau sur GitHub (une seule fois : gh auth login). Usage : publier.bat 2.7.4
if "%1"=="" (echo Usage : publier.bat NUMERO_DE_VERSION & exit /b 1)
gh repo view JV457/coconoyau >nul 2>&1 || gh repo create JV457/coconoyau --public --description "CocoNoyau - IA locale" || exit /b 1
gh release create v%1 CocoNoyau-Installer.exe CocoNoyau.zip --repo JV457/coconoyau --title "CocoNoyau %1" --notes "Voir les nouveautes dans l'application." || exit /b 1
echo Version %1 publiee : les applications installees proposeront la mise a jour.
