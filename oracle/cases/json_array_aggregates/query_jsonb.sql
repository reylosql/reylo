select json_array(select i.note from items i order by i.id returning jsonb) as notes
