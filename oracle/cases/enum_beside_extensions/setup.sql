-- Extensions that define an `=`, a `max` and casts to `text` of their own, none of which takes an enum.
create extension citext;
create extension hstore;
create extension vector;
create type st as enum ('void', 'open', 'paid');
create table invoices (id int primary key, es st not null, en st, cs text not null check (cs in ('void', 'open', 'paid')), name citext not null, due_on date not null, paid_at timestamptz);
insert into invoices values (1, 'void', null, 'void', 'A', '2026-01-01', null), (2, 'open', 'void', 'open', 'b', '2026-01-02', null), (3, 'paid', 'open', 'paid', 'C', '2026-01-03', '2026-01-04');
-- `citext` compares without case, so a test by it names no value a column holds.
create table loose (id int primary key, status text not null check (status in ('open', 'paid')), listed citext not null check (listed in ('open', 'paid')));
insert into loose values (1, 'paid', 'PAID'), (2, 'open', 'Open'), (3, 'paid', 'paid');
-- An enum of the database's own that a cast makes text, by which an extension's `=` may read it.
create type cased as enum ('Hi', 'Yo');
create cast (cased as text) with inout as implicit;
create table shouts (id int primary key, l cased not null);
insert into shouts values (1, 'Hi'), (2, 'Yo');
