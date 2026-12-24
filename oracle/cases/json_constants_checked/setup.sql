-- A constant beside a column a CHECK or a type holds to less than the constant is.
create domain slug as text check (value ~ '^[a-z]+$');
create type mood as enum ('happy', 'sad');
create table item (id int primary key, tag text not null check (tag ~ '^[a-z]+$'), slug slug not null, state text not null check (state in ('on', 'off')), n smallint not null check (n > 0), code varchar(4) not null, fixed char(3) not null, mood mood not null, name name not null);
insert into item values (1, 'abc', 'abc', 'on', 1, 'abcd', 'abc', 'happy', 'n'), (2, 'x', 'y', 'off', 5, 'a', 'b', 'sad', 'm'), (3, 'z', 'z', 'on', 7, '', 'c', 'sad', 'o');
