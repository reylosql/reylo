-- With lower_case_table_names 0 (Linux's default), `pets` and `Pets` are two tables; only the
-- first has the CHECK.
create table pets (id int primary key, kind varchar(10) not null, name varchar(10), check (kind <> 'dog' or name is not null));
create table Pets (id int primary key, kind varchar(10) not null, name varchar(10));
insert into pets values (1, 'dog', 'rex');
insert into Pets values (1, 'dog', null);
