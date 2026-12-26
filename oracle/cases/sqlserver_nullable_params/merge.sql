merge into members as m using (values (:id)) s (id) on m.id = s.id
when matched then update set note = :note, name = :name
when not matched then insert (team_id, name, note, rank) values (:team_id, :new_name, :new_note, :new_rank);
