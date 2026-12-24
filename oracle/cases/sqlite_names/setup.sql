-- SQLite folds ASCII case in a name and nothing else: `books`, `BOOKS` and "Books" are one table
-- and `ID` is its column `id`, while `été` is no spelling of `Été`. A declared column named
-- rowid, in any case, hides the rowid. A foreign key spells the table it refers to in any case too.
create table Books (id integer primary key, Title text not null, ISBN text unique, note text);
insert into Books values (1, 'a', 'x', null), (2, 'b', 'y', 'n');
create table "Été" (id integer primary key, v text);
create table rt (RowId integer, v text);
insert into rt values (1, 'a'), (1, 'b');
create table wr (K text primary key, v text) without rowid;
create table "my table" (id integer primary key, v text);
create trigger "skip one" before insert on "MY TABLE" begin select raise(ignore) where new.v = 'a'; end;
create table "User" (id integer primary key, email text unique);
create table "Post" (id integer primary key, authorId integer not null references user (id) on delete cascade);
create table "Draft" (id integer primary key, ownerId integer references USER (id) on delete set null);
insert into "User" values (1, 'a');
insert into "Post" values (1, 1);
insert into "Draft" values (1, 1);
