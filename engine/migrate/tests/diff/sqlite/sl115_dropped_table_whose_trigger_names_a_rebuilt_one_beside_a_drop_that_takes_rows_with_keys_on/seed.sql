insert into accounts values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 'core', 1), (2, 'infra', 2);
insert into projects values (1, 'core', null), (2, 'app', 1), (3, 'api', 2);
insert into sessions values (1, 1);
update accounts set team_id = id;
