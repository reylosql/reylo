-- An UPDATE ... FROM resolves its SET values and its WHERE on the SELECT SQLite builds for it, of the target and the FROM's items, so a parameter beside a column of either takes that column's type. That SELECT's first columns are the target's rowid, or a WITHOUT ROWID table's key, and its last the SET values; a virtual table's lists every column in its place, so its SET values take their columns' types as written.
create table accounts (id integer primary key, balance integer not null, name text);
create table moves (account_id integer not null, amount integer not null, tag text);
create table pairs (a integer not null, b integer not null, v integer not null, primary key (a, b)) without rowid;
create virtual table notes using fts5(title, body);
insert into accounts values (1, 10, 'a'), (2, 20, null);
insert into moves values (1, 5, 'x'), (2, 7, null);
insert into pairs values (1, 1, 0), (2, 1, 0);
insert into notes (rowid, title, body) values (1, 'a', 'b'), (2, 'c', null);
