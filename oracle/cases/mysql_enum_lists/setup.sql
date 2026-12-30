-- An ENUM holds one of its labels, or the empty string a session that isn't strict stores for any other. So a
-- test that no empty string passes, an `=` or an IN, leaves the labels it names, and any other leaves the column
-- whole and an expression over it text. Its comparisons take one label for another only by their case and
-- trailing spaces.
create table invoices (
  id int primary key,
  st enum('void', 'open', 'paid') not null,
  en enum('void', 'open', 'paid'),
  num int not null check (num in (1, 2, 3)),
  due_on date not null,
  paid_at datetime
);
insert into invoices values (1, 'void', null, 1, '2026-01-01', null), (2, 'open', 'void', 2, '2026-01-02', null), (3, 'paid', 'open', 3, '2026-01-03', '2026-01-04'), (4, 'open', 'paid', 2, '2026-01-05', '2026-01-06');
create table visits (id int primary key, invoice_id int, side enum('left', 'right') not null);
insert into visits values (1, 1, 'left'), (2, null, 'right'), (3, 3, 'right');
create view open_invoices as select id, st from invoices where st = 'open';
create table cased (id int primary key, st enum('Open', 'Paid') not null, bin enum('open', 'OPEN', 'paid') collate utf8mb4_bin not null, near enum('é', 'x', 'y') not null, lang enum('ch', 'h', 'x') collate utf8mb4_lithuanian_ci not null);
insert into cased values (1, 'Open', 'open', 'é', 'ch'), (2, 'Paid', 'OPEN', 'x', 'h'), (3, 'Open', 'paid', 'y', 'x');
-- One row of each label, and one that holds none.
create table loose (id int primary key, st enum('void', 'open', 'paid') not null);
insert into loose values (1, 'void'), (2, 'open'), (3, 'paid');
insert ignore into loose values (4, 'gone');
-- A bare name of a subquery's WHERE is its own FROM's column, though a table around it has one of that name.
create table shipments (id int primary key, st enum('open', 'shipped', 'void') not null, lines_ json not null);
insert into shipments values (1, 'shipped', '[{"sku": "a", "st": "open"}, {"sku": "b", "st": "void"}]'), (2, 'void', '[{"sku": "c", "st": "open"}]');
