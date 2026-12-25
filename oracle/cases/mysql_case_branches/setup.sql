-- A branch of a CASE is read as its row is under a WHERE of its WHEN, after each WHEN before it was not true.
create table invoices (
  id int primary key,
  status varchar(10) not null,
  due_on date not null,
  paid_at datetime,
  note varchar(20),
  level int not null,
  check (status <> 'paid' or paid_at is not null),
  check (status <> 'void' or note is not null),
  check (level in (1, 2, 3))
);
insert into invoices values (1, 'open', '2026-01-01', null, null, 1), (2, 'paid', '2026-01-02', '2026-01-03', null, 2), (3, 'void', '2026-01-04', null, 'twice', 3), (4, 'open', '2026-01-05', '2026-01-06', 'late', 1);
create table orders (id int primary key, invoice_id int, total int not null, foreign key (invoice_id) references invoices (id));
insert into orders values (1, 1, 5), (2, 2, 6), (3, null, 7), (4, 3, 8), (5, 2, 9);
create table exact (id int primary key, status varchar(10) collate utf8mb4_bin not null, paid_at datetime, check (status <> 'paid' or paid_at is not null));
insert into exact values (1, 'PAID', null), (2, 'paid', now());
create table loose (id int primary key, status varchar(10) not null, was varchar(10) collate utf8mb4_bin, paid_at datetime, check (status = 'draft' or paid_at is not null));
insert into loose values (1, 'DRAFT', null, null), (2, 'paid', 'x', now());
