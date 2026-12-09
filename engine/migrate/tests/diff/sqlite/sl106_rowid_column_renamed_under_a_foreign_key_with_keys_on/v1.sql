create table notes (id integer primary key, rowid integer, body text);
create unique index notes_k on notes (rowid);
create table refs (id integer primary key, n integer references notes (rowid));
