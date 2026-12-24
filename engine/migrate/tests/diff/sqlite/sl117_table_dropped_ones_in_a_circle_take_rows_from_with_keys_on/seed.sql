insert into accounts values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 1), (2, 2);
insert into posts values (1, 'one', 1), (2, 'two', 2), (3, 'three', null);
insert into awards values (1, null, 1);
insert into prizes values (1, null, 1);
update accounts set team_id = id;
