insert into projects values (1, 'site', null), (2, 'app', null);
insert into users values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 'core', 1, 1), (2, 'infra', 2, 2);
update projects set team_id = id;
update users set team_id = id;
