create table users (
  id bigint unsigned auto_increment primary key,
  email varchar(255) not null unique,
  name varchar(100) not null,
  bio text comment 'Shown on the profile page',
  role enum('admin', 'member') not null default 'member',
  tags set('a', 'b', 'c'),
  balance decimal(12, 2) not null default 0,
  score double,
  ratio float,
  active boolean not null default true,
  avatar blob,
  born date,
  created_at datetime(6) not null default current_timestamp(6),
  seen_at timestamp(3) null,
  wake time,
  prefs json,
  flags bit(8),
  joined year,
  tiny tinyint,
  small smallint unsigned,
  medium mediumint,
  big_un bigint unsigned
);
create table posts (
  id bigint unsigned auto_increment primary key,
  user_id bigint unsigned not null,
  title varchar(200) not null,
  body text not null,
  foreign key (user_id) references users (id)
);
create table events (
  id bigint unsigned auto_increment primary key,
  payload json not null,
  check (json_schema_valid('{"type":"object","properties":{"kind":{"enum":["click","key"]},"x":{"type":"integer"},"v":{"enum":[1,2]},"note":{"type":["string","null"]},"memo":{"type":["string","null"]},"labels":{"type":"object","properties":{"env":{"type":"string"}},"required":["env"],"additionalProperties":{"type":"string"}}},"required":["kind"]}', payload))
);
create table invoices (
  id bigint primary key,
  total decimal(20, 2) not null,
  discount decimal(20, 2),
  due date not null,
  paid date,
  sent_at datetime(6) not null,
  opened_at datetime(6),
  seen_at timestamp(6) not null
);
create table switches (
  id int primary key,
  lit bit(1) not null,
  mask bit(12),
  full bit(64) not null
);
create table places (
  id int primary key,
  spot point not null srid 4326,
  area geometry
);
create table members (
  email varchar(255) primary key,
  perks set('a', 'b', 'c') not null default 'a,b',
  code varbinary(8) not null default 'code',
  scores json not null default (json_array(1)),
  notes json,
  at datetime not null default '2026-01-02 03:04:05'
);
create table meters (
  id int not null,
  room smallint not null,
  pulses int unsigned not null,
  total bigint unsigned not null,
  index (pulses)
);
