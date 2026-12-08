create table notes (lookup integer, body text check ("notes".body <> ''));
