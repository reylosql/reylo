-- A row's member inserted into a column a CHECK keeps to a list of strings takes those strings alone, as a
-- parameter written there does, in a STRICT table or not, and with NULL where the column takes it. One written to
-- several columns takes the strings of every list, any string or NULL where only NULL passes them all, and is
-- refused where nothing does. OR IGNORE and a BEFORE trigger may skip a row the CHECK refuses, so there it is any
-- string, and so is one the statement reads.
create table orders (id integer primary key, status text not null default 'open' check (status in ('open', 'shipped', 'lost')), kind text check (kind in ('web', 'shop')), n integer check (n in (1, 2)), note text);
insert into orders values (1, 'open', 'web', 1, 'x'), (2, 'lost', null, null, null);
create table archive (id integer primary key, status text check (status in ('shipped', 'lost', 'gone')), kind text check (kind in ('fax', 'mail')), note text) strict;
insert into archive values (1, 'gone', 'fax', 'n');
create table guarded (id integer primary key, status text not null check (status in ('open', 'shipped')));
create trigger guard before insert on guarded when new.status = 'gone' begin select raise(ignore); end;
insert into guarded values (1, 'open');
create table pairs (id integer primary key, first text check (first in ('x', 'y', 'z')), second text check (second in ('y', 'z', 'w')), other text check (other in ('q')));
insert into pairs values (1, 'x', 'w', 'q');
