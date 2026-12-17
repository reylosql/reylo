declare @x float(10) = 16777216
update pos set counter = counter + 1 output inserted.k where k = @x
