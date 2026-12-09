create table notes (id integer primary key, ext_id integer, body text);
create unique index notes_k on notes (ext_id);
create table refs (id integer primary key, n integer references notes (ext_id));
