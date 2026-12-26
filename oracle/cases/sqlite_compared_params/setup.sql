-- A parameter compared with a column whose CHECK lists its values takes those values, but by order any
-- string, since one the list leaves out still comes before or after each that it holds.
create table payments (id integer primary key, status text not null check (status in ('open', 'paid', 'void')), was text check (was in ('open', 'paid', 'void')), kind text not null check (kind in ('card', 'cash')), note text, tries integer not null check (tries in (1, 2)));
insert into payments values (1, 'open', null, 'card', 'x', 1), (2, 'paid', 'open', 'cash', null, 2), (3, 'void', 'paid', 'card', 'open', 1);
create view open_payments as select id, status, note from payments where status <> 'void';
-- NOCASE takes another case for the string it lists, which the CHECK alone compares byte by byte.
create table marks (id integer primary key, mark text collate nocase not null check (mark in ('a', 'b')), word text collate nocase not null check (word collate binary in ('a', 'b')));
insert into marks values (1, 'A', 'a'), (2, 'b', 'b');
