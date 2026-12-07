# Security policy

## Reporting a vulnerability

Please do not open a public issue, discussion or pull request for a security problem.

Report it privately through GitHub: open the **Security** tab of this repository and choose **Report a vulnerability**
(<https://github.com/Scorp1o117/plinth/security/advisories/new>). Include the Plinth version, what you did, what you saw,
and what an attacker could gain. Do not attach real tokens, keys or personal files; redact them first.

You will get an answer within 7 days. This is a one-person project, so a fix can take longer; the report stays private until
a fixed version is out or we agree on a date.

## What counts

Examples: the local gateway answering requests it should refuse (other origins, other machines while Remote access is off),
a way to make the app run or write something outside its folders, a flaw in how updates or engine downloads are verified, a
secret (Hugging Face token, gateway key) that leaks into logs, diagnostics bundles or issue reports.

Out of scope: problems that need the attacker to already control your Windows account, the engines Plinth downloads (report
those upstream: llama.cpp, Basalt, Strata, PolyStrata), and the missing Windows code signature of the 0.1.0 installer (known).

## Supported versions

0.1.0 has not been released yet. Once it is, the newest release is the supported one.
