declare @v table (id int not null); insert into @v values (1), (1); select id from @v where id = 1
