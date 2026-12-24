insert into comments values (1, null, 'one', 1), (2, 1, 'two', 2), (3, 2, 'three', 3);
insert into files values (1, 1, 'a.png'), (2, 2, 'b.png'), (3, 3, 'c.png');
insert into comments_fts (comments_fts) values ('rebuild');
