insert into accounts values (1, 'a@example.com', null), (2, 'b@example.com', null);
insert into teams values (1, 1, null), (2, 2, null);
insert into badges values (1, 1, 1);
insert into prizes values (1, null, 1);
insert into awards values (1, 1, 1);
insert into posts values (1, 'one', 1), (2, 'two', 2), (3, 'three', null);
update accounts set team_id = id;
update teams set lead_id = 1 where id = 1;
update prizes set award_id = 1;
