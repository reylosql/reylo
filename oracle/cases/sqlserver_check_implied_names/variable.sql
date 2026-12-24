declare @kind varchar(10) = 'x'; select t.note from ta o join marked t on t.id = o.id where @kind = 'x' and o.id = 1
