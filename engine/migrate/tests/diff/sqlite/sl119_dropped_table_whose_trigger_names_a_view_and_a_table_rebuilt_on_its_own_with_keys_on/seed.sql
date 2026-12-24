insert into badges values (1, 'gold');
insert into people values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 'core', 1), (2, 'infra', 2);
insert into projects values (1, 'one', 1), (2, 'two', 2), (3, 'three', null);
insert into memberships values (1, 1);
update people set team_id = id;
