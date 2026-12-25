-- A NULL a statement writes inside the JSON it builds is null there, as text and numbers are themselves
-- (json_constants), so the branch that lacks a value says so. Two documents stay apart where one is null in
-- a place the other may fill, unless that other holds every value of the first. What leaves a NULL out
-- never writes a key or an item that is always one.
create domain code as text;
create table payment (id int primary key, kind text not null, last4 text, iban text, code text not null, amount int);
insert into payment values (1, 'card', '4242', null, 'a', 5), (2, 'bank', null, 'DE89', 'b', null), (3, 'cash', null, null, 'c', 7), (4, 'card', null, null, 'd', 0);
