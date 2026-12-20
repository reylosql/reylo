create table amounts (
  id int primary key,
  bucket int not null,
  tag nvarchar(32) not null,
  cost decimal(30,12) not null,
  qty bigint null
);
insert into amounts values
  (1, 1, N'alpha', 1234567890123456.123456789012, 9007199254740993),
  (2, 1, N'beta', 1.01, null),
  (3, 2, N'__proto__', 2.05, 2);
