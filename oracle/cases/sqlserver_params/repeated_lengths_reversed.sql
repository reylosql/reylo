select datalength(cast(:q as nvarchar(20)) + N'x') as bytes, cast(:q as nvarchar(max)) as wide
