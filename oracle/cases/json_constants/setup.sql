-- The constants a statement writes inside the JSON it builds, each typed as the same constant is as a
-- column of its own (literal_constants): text, a whole number, a double and a truth value as themselves,
-- through an aggregate, a WITH query, a view and a compound. A decimal keeps its digits as written, so it
-- is any decimal there. Documents that differ only in their constants are one, which lists each's.
create type mood as enum ('happy', 'sad');
create domain code as text;
create table payment (id int primary key, kind text not null, last4 text not null, iban text not null, note text);
insert into payment values (1, 'card', '4242', '', null), (2, 'bank', '', 'DE89', 'late'), (3, 'card', '1881', '', 'gift'), (4, 'bank', '', 'FR76', null), (5, 'bank', '', 'NL91', null);
create view methods as select id, case when kind = 'card' then jsonb_build_object('kind', 'card', 'last4', last4) else jsonb_build_object('kind', 'bank', 'iban', iban) end as method from payment;
