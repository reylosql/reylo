select datalength(:n + N'x') as n, datalength(:v + 'x') as v, datalength(:b + 0x01) as b, datalength(cast(:wide as nvarchar(max)) + N'x') as wide
