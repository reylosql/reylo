insert into amounts (id, whole, part, note) values (:id, :whole, :part, :note) on conflict (id) do update set whole = excluded.whole, part = part + :more returning whole, part, note
