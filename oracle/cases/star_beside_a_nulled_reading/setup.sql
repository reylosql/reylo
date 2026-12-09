-- A bare star expands to each reading's columns in turn, so an outer join that nulls one reading of a table leaves the others as they are.
create table ss (id int primary key);
create table t4 (id int primary key, tid int not null default 0, a text not null, st text not null default 'pending', short int not null, b text);
