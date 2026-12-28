package com.example.core;

import java.util.List;
import java.util.Optional;

/**
 * Repository interface for User entities.
 * Provides CRUD operations with default implementations.
 */
public interface UserRepository {
    /**
     * Finds a user by ID.
     * @param id the user ID
     * @return the user if found
     */
    Optional<User> findById(Long id);
    
    /**
     * Finds all users.
     * @return list of all users
     */
    List<User> findAll();
    
    /**
     * Saves a user (create or update).
     * Default implementation logs the operation.
     * @param user the user to save
     * @return the saved user
     */
    default User save(User user) {
        System.out.println("Saving user: " + user.getName());
        return user;
    }
    
    /**
     * Deletes a user by ID.
     * @param id the user ID
     */
    void deleteById(Long id);
}
