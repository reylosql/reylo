create table teams (id int not null primary key, name nvarchar(40) not null);
create table members (id int identity(1, 1) not null primary key, team_id int not null, name nvarchar(40) not null, Note nvarchar(40) null, rank int null, label as concat(name, N'!'));
create table x (id int not null primary key, team_id int not null, note nvarchar(40) not null);
insert into teams values (1, N'red'), (2, N'blue');
insert into members (team_id, name, Note, rank) values (1, N'Ada', N'first', 1), (2, N'Bob', null, null);
insert into x values (1, 1, N'kept');
