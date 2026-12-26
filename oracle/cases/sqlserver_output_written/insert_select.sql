insert into orgs (id, name) output inserted.name select top 1 99, name from src
