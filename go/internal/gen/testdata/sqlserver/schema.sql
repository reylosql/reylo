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
