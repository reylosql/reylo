insert into teams values (1, 'core', null), (2, 'infra', null);
insert into users values (1, 'a', 1), (2, 'b', 2), (3, 'c', 1);
update teams set owner_id = id;
