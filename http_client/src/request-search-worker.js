import { searchRequests } from './request-search.js';

self.onmessage = ({ data }) => {
  try {
    const { query, active, closed, archive } = data;
    self.postMessage({ entries: searchRequests(query, active, closed, archive) });
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
