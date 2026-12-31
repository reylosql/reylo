begin try
  insert into orders (total, placed_at) values (@total, @at)
end try
begin catch
  select error_number() as code
end catch
