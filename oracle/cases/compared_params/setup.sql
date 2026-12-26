-- A parameter compared with a column whose CHECK lists its values takes those values, as one compared
-- with an enum's column takes the enum's: each statement here is written over both (`_enum`). By order
-- it takes any string, since one the list leaves out still comes before or after each that it holds.
create type stage as enum ('open', 'paid', 'void');
create table payments (id int primary key, status text not null check (status in ('open', 'paid', 'void')), was varchar(9) check (was in ('open', 'paid', 'void')), kind text not null check (kind in ('card', 'cash')), note text, tries int not null check (tries in (1, 2)));
create table tickets (id int primary key, status stage not null, was stage, note text);
create table logs (id int primary key, status text not null, note text);
insert into payments values (1, 'open', null, 'card', 'x', 1), (2, 'paid', 'open', 'cash', null, 2), (3, 'void', 'paid', 'card', 'open', 1);
insert into tickets values (1, 'open', null, 'x'), (2, 'paid', 'open', null), (3, 'void', 'paid', 'open');
insert into logs values (1, 'other', null), (2, 'open', null);
create view open_payments as select id, status, note from payments where status <> 'void';
create view open_tickets as select id, status, note from tickets where status <> 'void';
-- A char pads what it lists, and a nondeterministic collation takes another string for one.
create collation loose (provider = icu, locale = 'und-u-ka-shifted-ks-level1', deterministic = false);
create table marks (id int primary key, code char(3) not null check (code in ('a', 'b')), mark text collate loose not null check (mark in ('ab', 'c')));
insert into marks values (1, 'a', 'a-b'), (2, 'b', 'C');
-- A list of one value.
create table posts (id int primary key, kind text not null check (kind = 'post'));
insert into posts values (1, 'post');
