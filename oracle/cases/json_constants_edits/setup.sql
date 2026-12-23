-- Documents that differ in a constant and in an object an edit makes: the reading without the edits
-- joins them, and the one with the edits must still fill both in.
create table payment (id int primary key, kind text not null, iban text not null, note text);
insert into payment values (1, 'card', '', null), (2, 'bank', 'DE89', 'late'), (3, 'card', '', 'gift');
