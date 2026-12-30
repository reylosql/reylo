create table users (
  id int identity primary key,
  uid uniqueidentifier not null default newid(),
  email nvarchar(255) not null unique,
  name nvarchar(100) not null,
  bio nvarchar(max),
  active bit not null default 1,
  balance decimal(12, 2) not null default 0,
  wallet money,
  score float,
  ratio real,
  tiny tinyint,
  small smallint,
  big bigint,
  avatar varbinary(max),
  born date,
  created_at datetime2(3) not null default sysutcdatetime(),
  seen_at datetimeoffset(3),
  legacy datetime,
  ref uniqueidentifier
);
create table posts (
  id int identity primary key,
  user_id int not null references users (id),
  title nvarchar(200) not null
);
create table codes (
  id int identity primary key,
  code varchar(10) collate SQL_Latin1_General_CP1_CI_AS not null unique,
  tag char(4),
  place varchar(40) collate Latin1_General_100_CI_AS_SC_UTF8,
  body varchar(8000),
  born date,
  at datetime,
  minute smalldatetime,
  hash binary(4),
  blob image
);
create table invoices (
  id uniqueidentifier primary key,
  total decimal(20, 2) not null,
  discount money,
  due date not null,
  paid date,
  sent_at datetime2 not null,
  opened_at smalldatetime,
  opens time not null,
  closes time(0)
);
