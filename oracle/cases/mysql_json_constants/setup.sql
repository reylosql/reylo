-- The constants a statement writes inside the JSON it builds, each typed as the same constant is as a
-- column of its own (mysql_literal_constants): text, a whole number, a double and a truth value as themselves,
-- through an aggregate, a WITH query, a view and a compound. A decimal keeps its digits as written, so it
-- is any decimal there. Documents that differ only in their constants are one, which lists each's.
create table payment (id int primary key, kind varchar(20) not null, last4 varchar(20) not null, iban varchar(20) not null, note varchar(20));
insert into payment values (1, 'card', '4242', '', null), (2, 'bank', '', 'DE89', 'late'), (3, 'card', '1881', '', 'gift'), (4, 'bank', '', 'FR76', null), (5, 'bank', '', 'NL91', null);
create view methods as select id, case when kind = 'card' then json_object('kind', 'card', 'last4', last4) else json_object('kind', 'bank', 'iban', iban) end as method from payment;
