-- A unique text or blob key equals one value at most of another table's column where the comparison
-- is under BINARY or the key's own collation. Under another, or where one side is a number, two keys
-- may be equal: 'a' and 'A' are one text under NOCASE, and '01' and '1' one number.
create table k (id integer primary key, raw blob unique, exact text unique, folded text collate nocase unique);
insert into k values (1, x'61', 'a', 'a'), (2, x'6100', 'A', 'b'), (3, x'41', '01', 'c'), (4, x'42', '1', 'd');
create table v (id integer primary key, raw blob not null, exact text not null, folded text collate nocase not null, num integer not null, loose);
insert into v values (1, x'61', 'a', 'a', 1, 'a'), (2, x'41', 'A', 'A', 2, x'61');
