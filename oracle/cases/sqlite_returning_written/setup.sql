-- A write's RETURNING reads the row as the write left it: a column the statement wrote a non-null
-- value to holds that value. SQLite computes an UPDATE's values before its BEFORE triggers run
-- and loads again only the columns the UPDATE leaves alone, no trigger can assign NEW, and
-- RETURNING reports each row before the AFTER triggers run.
create table t (id integer primary key, note text, at text, n integer) strict;
insert into t values (1, null, null, null), (2, 'b', 'x', 2);
create table src (id integer primary key, note text) strict;
insert into src values (1, null), (3, 'c');
create table trig (id integer primary key, note text, other text);
insert into trig values (1, 'a', 'o');
create trigger trig_before before update on trig begin update trig set note = null, other = null where id = new.id; end;
create trigger trig_after after insert on trig begin update trig set note = null where id = new.id; end;
create view tv as select id, note from t;
create trigger tv_insert instead of insert on tv begin insert into t (id, note) values (new.id, null); end;
-- What a WHERE read of a row is what the write returns of it, in each column the write leaves alone.
create table keyed (id text primary key, name text);
insert into keyed values ('a', null), (null, 'b');
create table gone (id integer primary key, note text);
insert into gone values (1, 'a');
create trigger gone_before before delete on gone begin update gone set note = null where id = old.id; end;
create table made (id integer primary key, a integer, twice integer as (a * 2));
insert into made (id, a) values (1, 1), (2, null);
create table paid (id integer primary key, status text not null check (status in ('open', 'paid')), at text, note text, check (status <> 'paid' or at is not null));
insert into paid values (1, 'paid', 'x', null), (2, 'open', null, null);

-- A write of several rows reads each again after what the row before it set off.
create table replies (id integer primary key, parent integer references replies (id) on delete set null);
insert into replies values (1, null), (2, 1), (3, 2), (4, 3);
create table staff (id integer primary key, email text, boss integer);
insert into staff values (1, 'a', null), (2, 'b', 1), (3, 'c', 2);
create trigger staff_after after delete on staff begin update staff set email = null where boss = old.id; end;
