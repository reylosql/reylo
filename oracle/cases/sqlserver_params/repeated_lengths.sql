select cast(:q as nvarchar(max)) as wide, datalength(:q + N'x') as bytes
