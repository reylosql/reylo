begin try
  insert into orders (total, placed_at) output inserted.id values (@total, @at)
end try
begin catch
  if @@trancount > 0 rollback;
  throw;
end catch
