select id from customers where (cast(:name as nvarchar(100)) is null or name = cast(:name as nvarchar(100)))
