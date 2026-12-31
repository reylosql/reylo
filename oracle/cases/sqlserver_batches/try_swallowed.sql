begin try
  insert into orders (total, placed_at) output inserted.id values (@total, @at)
end try
begin catch
  print error_message()
end catch
