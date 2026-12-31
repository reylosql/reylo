-- information_schema writes an ENUM's or a SET's labels with a backslash before a line feed (`\n`),
-- a carriage return (`\r`), a NUL (`\0`) and a backslash, and a quote doubled.
create table labelled (id int primary key, e enum('a\nb', 'cr\rx', 'b\\s', 'it''s', 'q') not null, s set('x\ny', 'z') not null);
insert into labelled values (1, 'a\nb', 'x\ny'), (2, 'cr\rx', ''), (3, 'b\\s', 'z'), (4, 'it''s', 'x\ny,z');
-- It is utf8mb3, and writes a character past U+FFFF as `?`, so those labels aren't known, and the column is text.
create table reactions (id int primary key, kind enum('👍', 'no') character set utf8mb4 not null, tags set('🎉', 'x') character set utf8mb4 not null);
insert into reactions values (1, '👍', '🎉,x'), (2, 'no', 'x');
