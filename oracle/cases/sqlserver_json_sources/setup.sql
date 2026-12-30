-- Values SQL Server writes into a document from somewhere other than a column of a table: a literal in
-- hex, the document a function changed, and one read through a derived table or a WITH query.
create table orders (id int not null primary key, customer_id int not null, total decimal(20, 2) not null, code varbinary(8) null, meta nvarchar(200) null check (isjson(meta) = 1));
insert into orders (id, customer_id, total, code, meta) values (1, 1, 123456789012345678.90, 0x0102, N'{"tags":["a"]}'), (2, 1, 0.50, null, null), (3, 2, 7, 0xFF, N'{}');
go
create view documents as select o.id, (select o.id, o.total for json path) as doc, o.meta as text, upper(o.meta) as loud from orders o
go
create view nested_documents as select id, doc as renamed from documents
go
create function documents_of(@customer int) returns table as return select o.id, (select o.total as total for json path) as doc from orders o where o.customer_id = @customer
