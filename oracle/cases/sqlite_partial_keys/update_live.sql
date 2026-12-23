update members set notes = 'n' where tenant = 1 and email = 'x' and deleted_at is null returning id
