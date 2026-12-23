declare @t table (id int, kind varchar(10), note nvarchar(10)); insert into @t values (1, 'x', null); select t.note from ta o join @t t on t.id = o.id where t.kind = 'x'
