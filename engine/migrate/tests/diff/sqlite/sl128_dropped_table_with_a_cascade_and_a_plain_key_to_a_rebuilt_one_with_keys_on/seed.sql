insert into orgs values (1, 'acme');
insert into teams values (1, 'core', 1, null, null);
insert into users values (1, 'a', 1);
update teams set owner_id = 1;
