insert into accounts values (1, 'ada', null), (2, 'grace', null);
insert into teams values (1, 'core', 1), (2, 'infra', 2);
insert into invites values (1, 'a@example.com', 1), (2, 'b@example.com', 2);
insert into projects values (1, 'site', 1), (2, 'app', 1), (3, 'api', 2);
insert into tasks values (1, 'ship', 1), (2, 'test', 3);
update accounts set team_id = id;
