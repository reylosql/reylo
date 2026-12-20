update payments p set label = null where p.label is not null returning p.label as value
