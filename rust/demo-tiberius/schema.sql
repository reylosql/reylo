-- The demo's schema on SQL Server, made anew in the database DATABASE_URL names.
drop table if exists orders;
drop table if exists users;
create table users (
  id int identity(1, 1) primary key,
  name nvarchar(100) not null,
  email varchar(255) null unique,
  status varchar(10) not null default 'new' check (status in ('new', 'active', 'gone')),
  active bit not null default 1,
  token uniqueidentifier null,
  created_at datetime2(3) not null default sysutcdatetime()
);
create table orders (
  id bigint identity(1, 1) primary key,
  user_id int not null references users (id),
  total decimal(12, 2) not null,
  fee money null,
  weight real null,
  ratio float null,
  level tinyint null,
  rank smallint null,
  placed_at datetimeoffset(3) not null default sysdatetimeoffset(),
  legacy datetime null,
  minute smalldatetime null,
  ships_on date null,
  opens time(0) null,
  receipt varbinary(max) null,
  note nvarchar(max) null,
  layout xml null
);
insert into users (name, email, status, token, created_at) values (N'Ada 😀', 'ada@example.com', 'active', '6F9619FF-8B86-D011-B42D-00C04FC964FF', '2026-10-20T10:00:00.123'), (N'Bob', null, 'new', null, '2026-10-21T00:00:00');
insert into orders (user_id, total, fee, weight, ratio, level, rank, placed_at, legacy, minute, ships_on, opens, receipt, note, layout)
  values (1, 1234567890.12, 214748.3647, 1.5, 0.1, 255, -32768, '2026-10-20T23:30:00.500+05:30', '2026-10-20T23:59:59.997', '2026-10-20T10:00:00', '9999-12-31', '23:59:59', 0x00ff10, N'a "quote"', N'<a>1</a>');
insert into orders (user_id, total, placed_at) values (1, 0.05, '2026-01-01T00:00:00+00:00');
