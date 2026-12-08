create table notes (rowid integer, body text check ("notes".body <> '' and length("notes".body) < 100));
