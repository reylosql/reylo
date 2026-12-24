insert into accounts values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 'core', 1), (2, 'infra', 2);
insert into projects values (1, 'site', '2026-01-01', 1), (2, 'app', '2026-01-02', 2);
update accounts set team_id = id;
