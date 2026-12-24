insert into accounts values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into "table teams" values (1, 'core', 1), (2, 'infra', 2);
insert into projects values (1, 'one', 1), (2, 'two', 2), (3, 'three', null);
update accounts set team_id = id;
