insert into members (team_id, name, note) select :team_id, :name, :note where not exists (select 1 from teams where id = 9)
