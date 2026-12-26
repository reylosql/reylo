-- A branch of a case is read as its row is under a WHERE of its condition, after each before it was not true.
create table invoices (
  id int primary key,
  status varchar(10) not null,
  due_on date not null,
  paid_on date,
  note varchar(20),
  check (status <> 'paid' or paid_on is not null),
  check (status <> 'void' or note is not null)
);
insert into invoices values (1, 'open', '2026-01-01', null, null), (2, 'paid', '2026-01-02', '2026-01-03', null), (3, 'void', '2026-01-04', null, 'twice'), (4, 'open', '2026-01-05', '2026-01-06', 'late');
create table orders (id int primary key, invoice_id int references invoices, total int not null);
insert into orders values (1, 1, 5), (2, 2, 6), (3, null, 7), (4, 3, 8), (5, 2, 9);
