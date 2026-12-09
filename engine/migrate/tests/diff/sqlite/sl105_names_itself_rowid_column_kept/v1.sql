create table notes (rowid integer, body text check ("notes".body <> ''));
