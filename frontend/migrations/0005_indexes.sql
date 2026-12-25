-- Secondary indexes for hierarchical region lookups, country filtering, and timestamp range queries

CREATE INDEX IF NOT EXISTS idx_visited_regions_parent_id ON visited_regions(parent_id);
CREATE INDEX IF NOT EXISTS idx_visited_regions_country ON visited_regions(country);
CREATE INDEX IF NOT EXISTS idx_tracks_time_range ON tracks(start_time, end_time);
