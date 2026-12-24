select note from padded where k <> all (array['A '::bpchar]::text[])
