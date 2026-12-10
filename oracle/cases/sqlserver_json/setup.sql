create table users (
  id int not null primary key,
  name nvarchar(40) not null,
  nick nvarchar(20) null,
  active bit not null
);
create table posts (
  id int not null primary key,
  user_id int not null references users (id),
  title nvarchar(80) not null,
  body nvarchar(max) null,
  score decimal(10, 2) not null,
  at datetime2(3) not null,
  tag uniqueidentifier null
);
insert into users values (1, N'Ada', null, 1), (2, N'Grace', N'g', 0), (3, N'Edsger', null, 1);
insert into posts values
  (1, 1, N'First', N'hello', 1.50, '2026-01-01T00:00:00', newid()),
  (2, 1, N'Second', null, 0, '2026-02-01T12:30:00.123', null),
  (3, 2, N'Third', N'x', -2.25, '2026-03-01', null);
-- SQL Server writes no JSON for a CLR type inside json_object() or json_array() (2025 refuses it as
-- it runs, 2022 writes an empty XML string), so a document holding one is refused; its text is typed.
-- A float is written with 16 significant digits and a real with 8: a number of no float's width.
create table places (
  id int not null primary key,
  path hierarchyid null,
  spot geometry null,
  ratio float not null,
  share real not null
);
insert into places values
  (1, hierarchyid::Parse('/1/2.5/'), geometry::Point(1, 2, 0), 0.30000000000000004E0, 1.3670428517498439E-17),
  (2, null, null, 1.7976931348623157E308, 3.4028234663852886E38);
