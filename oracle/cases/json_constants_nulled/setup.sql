-- A constant that a grouping set, a window or a FILTER may leave out.
create table payment (id int primary key, kind text not null, iban text not null, note text);
insert into payment values (1, 'card', '', null), (2, 'bank', 'DE89', 'late'), (3, 'card', '', 'gift');
