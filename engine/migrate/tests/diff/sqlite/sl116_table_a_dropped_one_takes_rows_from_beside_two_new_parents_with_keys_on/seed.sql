insert into orgs values (1, 'acme');
insert into plans values (1, 'free');
insert into users values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 'core', 1), (2, 'infra', 2);
update users set team_id = id;
