insert into accounts values (1, null);
insert into users values (1, 1, null), (2, 1, 1);
update accounts set user_id = 1;
insert into posts values (1, null);
insert into comments values (1, 1, 2);
update posts set comment_id = 1;
insert into logs values (1, 1);
