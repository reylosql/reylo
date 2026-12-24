insert into accounts values (1, null), (2, null);
insert into teams values (1, 1), (2, 2);
insert into projects values (1, 'one', 1, 10), (2, 'two', 2, 20);
update accounts set team_id = id;
