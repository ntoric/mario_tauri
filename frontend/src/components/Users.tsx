import React, { useState, useEffect, useMemo } from 'react';
import { Plus, Edit2, Trash2, X, Lock, Eye, EyeOff, Power, Loader2 } from 'lucide-react';
import { useDataStore, useAuthStore } from '../stores';
import { usePageHeader } from '../contexts/PageHeaderContext';
import { useConfirm } from '../hooks/useConfirm';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Button } from '../components/ui/Button';
import Pagination from '../components/ui/Pagination';
import notify from '../utils/toast';
import { OfflineNotice } from './OnlineOnly';
import { useCloudConnection } from '../hooks/useCloudConnection';

const PAGE_SIZE = 10;

const ROLES = [
  { value: 'superadmin', label: 'Super Admin', description: 'Full system access' },
  { value: 'business_owner', label: 'Business Owner', description: 'Can manage multiple stores' },
  { value: 'business_admin', label: 'Business Admin', description: 'Store administrator' },
  { value: 'staff', label: 'Staff', description: 'Regular staff member' },
];

// Roles available for business_admin to assign
const BUSINESS_ADMIN_ROLES = [
  { value: 'business_admin', label: 'Business Admin', description: 'Store administrator' },
  { value: 'staff', label: 'Staff', description: 'Regular staff member' },
];

const Users: React.FC = () => {
  const { users, stores, createUser, updateUser, deleteUser, resetPassword, fetchUsers, fetchStores } = useDataStore();
  const { user: currentUser, currentStoreId } = useAuthStore();
  const { setHeaderContent } = usePageHeader();
  const { confirm, confirmState, handleConfirm, handleCancel } = useConfirm();
  const [showModal, setShowModal] = useState(false);

  // User management always talks to the cloud (see the offline notice below).
  const { connected, checking, retry } = useCloudConnection();

  // Fetch data on mount, and again once the connection is back.
  useEffect(() => {
    if (!connected) return;
    fetchUsers();
    fetchStores();
  }, [fetchUsers, fetchStores, connected]);
  const [showPasswordModal, setShowPasswordModal] = useState(false);
  const [currentPage, setCurrentPage] = useState(1);
  const [editingUser, setEditingUser] = useState<any>(null);
  const [passwordUser, setPasswordUser] = useState<any>(null);
  const [showPassword, setShowPassword] = useState(false);
  const [passwordError, setPasswordError] = useState('');

  
  // Loading states
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [isPasswordSubmitting, setIsPasswordSubmitting] = useState(false);
  const [loadingUserId, setLoadingUserId] = useState<string | null>(null);

  const [form, setForm] = useState({
    username: '',
    password: '',
    name: '',
    email: '',
    role: 'staff',
    storeId: '',
    storeIds: [] as string[],
  });

  const [passwordForm, setPasswordForm] = useState({
    password: '',
    confirmPassword: '',
  });

  const isBusinessAdmin = currentUser?.role === 'business_admin';
  const isBusinessOwner = currentUser?.role === 'business_owner';
  const isSuperAdmin = currentUser?.role === 'superadmin';

  const openModal = (user?: any) => {
    if (user) {
      setEditingUser(user);
      setForm({
        username: user.username,
        password: '',
        name: user.name,
        email: user.email || '',
        role: user.role,
        storeId: user.storeId || '',
        storeIds: user.storeIds || [],
      });
    } else {
      setEditingUser(null);
      // For business_admin, auto-assign to their current store
      const defaultStoreId = isBusinessAdmin ? currentStoreId : (stores[0]?.id || '');
      setForm({
        username: '',
        password: '',
        name: '',
        email: '',
        role: 'staff',
        storeId: defaultStoreId || '',
        storeIds: [],
      });
    }
    setShowModal(true);
  };

  const [error, setError] = useState('');

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError('');
    setIsSubmitting(true);
    
    // For business_admin, don't send storeId - backend will auto-assign to their store
    const storeId = isBusinessAdmin ? undefined : 
      (form.role === 'staff' || form.role === 'business_admin' ? form.storeId : undefined);
    
    const userData = {
      username: form.username,
      password: form.password,
      name: form.name,
      email: form.email,
      role: form.role,
      storeId: storeId,
      storeIds: form.role === 'business_owner' ? form.storeIds : undefined,
    };

    try {
      if (editingUser) {
        const updateData = { ...userData };
        delete (updateData as any).password;
        await updateUser(editingUser.id, updateData);
        notify.success(`User "${form.name || form.username}" updated`);
      } else {
        await createUser(userData);
        notify.success(`User "${form.name || form.username}" created`);
      }
      setShowModal(false);
      setForm({ username: '', password: '', name: '', email: '', role: 'staff', storeId: '', storeIds: [] });
    } catch (err: any) {
      console.error('Failed to create user:', err);
      setError(err.message || 'Failed to save user');
    } finally {
      setIsSubmitting(false);
    }
  };

  const openPasswordModal = (user: any) => {
    setPasswordUser(user);
    setPasswordForm({ password: '', confirmPassword: '' });
    setPasswordError('');
    setShowPassword(false);
    setShowPasswordModal(true);
  };

  const handlePasswordChange = async (e: React.FormEvent) => {
    e.preventDefault();
    setPasswordError('');

    if (passwordForm.password.length < 6) {
      setPasswordError('Password must be at least 6 characters');
      return;
    }

    if (passwordForm.password !== passwordForm.confirmPassword) {
      setPasswordError('Passwords do not match');
      return;
    }

    setIsPasswordSubmitting(true);
    try {
      await resetPassword(passwordUser.id, passwordForm.password);
      notify.success(`Password reset for ${passwordUser.name}`);
      setPasswordForm({ password: '', confirmPassword: '' });
      setShowPasswordModal(false);
    } catch (err: any) {
      setPasswordError(err.message || 'Failed to reset password');
    } finally {
      setIsPasswordSubmitting(false);
    }
  };

  const canManageRole = (role: string) => {
    if (currentUser?.role === 'superadmin') return true;
    if (currentUser?.role === 'business_owner') return role !== 'superadmin';
    if (currentUser?.role === 'business_admin') return role === 'staff' || role === 'business_admin';
    return false;
  };

  const handleDeleteUser = async (user: any) => {
    const confirmed = await confirm({
      title: 'Delete User',
      message: `Are you sure you want to delete "${user.name}" (${user.username})? This action cannot be undone.`,
      confirmLabel: 'Delete',
      variant: 'danger',
    });
    
    if (confirmed) {
      setLoadingUserId(user.id);
      try {
        await deleteUser(user.id);
        notify.success(`User "${user.name}" deleted`);
      } catch (err: any) {
        notify.error(err.message || 'Failed to delete user');
      } finally {
        setLoadingUserId(null);
      }
    }
  };

  const handleToggleActive = async (user: any) => {
    const action = user.isActive ? 'disable' : 'enable';
    const confirmed = await confirm({
      title: `${action.charAt(0).toUpperCase() + action.slice(1)} User`,
      message: `Are you sure you want to ${action} "${user.name}" (${user.username})?`,
      confirmLabel: action === 'disable' ? 'Disable' : 'Enable',
      variant: action === 'disable' ? 'warning' : 'info',
    });
    
    if (confirmed) {
      setLoadingUserId(user.id);
      try {
        await updateUser(user.id, { isActive: !user.isActive });
        notify.success(`User "${user.name}" ${user.isActive ? 'disabled' : 'enabled'}`);
      } catch (err: any) {
        notify.error(err.message || 'Failed to update user');
      } finally {
        setLoadingUserId(null);
      }
    }
  };

  const getAvailableRoles = () => {
    if (isBusinessAdmin) {
      return BUSINESS_ADMIN_ROLES;
    }
    return ROLES.filter(r => canManageRole(r.value));
  };

  const getRoleLabel = (role: string) => {
    return ROLES.find(r => r.value === role)?.label || role;
  };

  // Set page header
  useEffect(() => {
    setHeaderContent({
      title: 'User Management',
      subtitle: 'Manage system users and permissions',
      actions: (
        <button
          className="gr-btn gr-btn--primary"
          onClick={() => openModal()}
          disabled={!connected}
          title={connected ? undefined : 'Connect to the internet to add users'}
        >
          <Plus size={18} />
          Add User
        </button>
      ),
    });
  }, [setHeaderContent, connected]);

  const paginatedUsers = useMemo(() => {
    const start = (currentPage - 1) * PAGE_SIZE;
    return users.slice(start, start + PAGE_SIZE);
  }, [users, currentPage]);

  if (!connected) {
    return (
      <OfflineNotice
        text="User management needs an internet connection. Connect to the internet to view, add or change users. Billing and everything else keep working offline."
        checking={checking}
        onRetry={() => void retry()}
      />
    );
  }

  return (
    <div>
      <div className="gr-card">
        <div className="gr-card__body" style={{ padding: 0, display: 'flex', flexDirection: 'column', overflow: 'hidden' }}>
          <div className="gr-tablewrap">
            <table className="gr-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Username</th>
                  <th>Role</th>
                  <th>Store</th>
                  <th>Status</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {paginatedUsers.map((user: any) => (
                <tr key={user.id}>
                  <td>
                    <strong>{user.name}</strong>
                    <div style={{ fontSize: '0.875rem', color: 'var(--gray-600)' }}>{user.email}</div>
                  </td>
                  <td>{user.username}</td>
                  <td><span className="gr-badge gr-badge--red">{getRoleLabel(user.role)}</span></td>
                  <td>{user.storeName || user.storeIds?.length > 0 ? `${user.storeIds?.length || 1} store(s)` : '-'}</td>
                  <td>
                    <span className={`gr-badge ${user.isActive ? 'badge-success' : 'badge-danger'}`}>
                      {user.isActive ? 'Active' : 'Inactive'}
                    </span>
                  </td>
                  <td>
                    <div className="action-btns">
                      <button className="gr-iconbtn gr-iconbtn--sm edit" onClick={() => openModal(user)} title="Edit User">
                        <Edit2 size={14} />
                      </button>
                      {(currentUser?.role === 'superadmin' || currentUser?.role === 'business_owner') && (
                        <button 
                          className="gr-iconbtn gr-iconbtn--sm" 
                          style={{ background: 'rgba(255, 193, 7, 0.1)', color: 'var(--warning)' }} 
                          onClick={() => openPasswordModal(user)} 
                          title="Reset Password"
                        >
                          <Lock size={14} />
                        </button>
                      )}
                      {canManageRole(user.role) && user.id !== currentUser?.id && (
                        <>
                          <button 
                            className="gr-iconbtn gr-iconbtn--sm" 
                            style={{ 
                              background: user.isActive ? 'rgba(239, 68, 68, 0.1)' : 'rgba(34, 197, 94, 0.1)', 
                              color: user.isActive ? 'var(--danger)' : 'var(--success)',
                              opacity: loadingUserId === user.id ? 0.5 : 1,
                              cursor: loadingUserId === user.id ? 'not-allowed' : 'pointer'
                            }} 
                            onClick={() => handleToggleActive(user)}
                            title={user.isActive ? 'Disable User' : 'Enable User'}
                            disabled={loadingUserId === user.id}
                          >
                            {loadingUserId === user.id ? (
                              <Loader2 size={14} className="animate-spin" />
                            ) : (
                              <Power size={14} />
                            )}
                          </button>
                          <button 
                            className="gr-iconbtn gr-iconbtn--sm delete" 
                            onClick={() => handleDeleteUser(user)}
                            title="Delete User"
                            style={{
                              opacity: loadingUserId === user.id ? 0.5 : 1,
                              cursor: loadingUserId === user.id ? 'not-allowed' : 'pointer'
                            }}
                            disabled={loadingUserId === user.id}
                          >
                            {loadingUserId === user.id ? (
                              <Loader2 size={14} className="animate-spin" />
                            ) : (
                              <Trash2 size={14} />
                            )}
                          </button>
                        </>
                      )}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          </div>
          <Pagination
            currentPage={currentPage}
            totalPages={Math.ceil(users.length / PAGE_SIZE)}
            totalItems={users.length}
            pageSize={PAGE_SIZE}
            onPageChange={setCurrentPage}
          />
        </div>
      </div>

      {/* User Modal */}
      {showModal && (
        <div className="gr-modal-live is-open" onClick={() => setShowModal(false)}>
          <div className="gr-modal" style={{ maxWidth: '600px' }} onClick={e => e.stopPropagation()}>
            <div className="gr-modal__head">
              <h2>{editingUser ? 'Edit User' : 'Add New User'}</h2>
              <button className="gr-iconbtn" onClick={() => setShowModal(false)}>
                <X size={20} />
              </button>
            </div>
            <form onSubmit={handleSubmit}>
              <div className="gr-modal__body">
                <div className="gr-grid gr-form2">
                  <div className="gr-field">
                    <label>Full Name</label>
                    <input
                      type="text"
                      value={form.name}
                      onChange={e => setForm({ ...form, name: e.target.value })}
                      required
                    />
                  </div>
                  <div className="gr-field">
                    <label>Username</label>
                    <input
                      type="text"
                      value={form.username}
                      onChange={e => setForm({ ...form, username: e.target.value })}
                      required
                      disabled={!!editingUser}
                    />
                  </div>
                </div>
                
                {!editingUser && (
                  <div className="gr-field">
                    <label>Password</label>
                    <input
                      type="password"
                      value={form.password}
                      onChange={e => setForm({ ...form, password: e.target.value })}
                      required={!editingUser}
                    />
                  </div>
                )}

                <div className="gr-grid gr-form2">
                  <div className="gr-field">
                    <label>Email</label>
                    <input
                      type="email"
                      value={form.email}
                      onChange={e => setForm({ ...form, email: e.target.value })}
                    />
                  </div>
                  <div className="gr-field">
                    <label>Role</label>
                    <select
                      value={form.role}
                      onChange={e => setForm({ ...form, role: e.target.value })}
                      required
                    >
                      {getAvailableRoles().map(role => (
                        <option key={role.value} value={role.value}>{role.label}</option>
                      ))}
                    </select>
                  </div>
                </div>

                {(form.role === 'staff' || form.role === 'business_admin') && !isBusinessAdmin && (
                  <div className="gr-field">
                    <label>Assigned Store</label>
                    <select
                      value={form.storeId}
                      onChange={e => setForm({ ...form, storeId: e.target.value })}
                      required
                    >
                      <option value="">Select Store</option>
                      {stores.map(store => (
                        <option key={store.id} value={store.id}>{store.name} - {store.branch}</option>
                      ))}
                    </select>
                  </div>
                )}

                

                {form.role === 'business_owner' && (
                  <div className="gr-field">
                    <label>Assigned Stores</label>
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.5rem', marginTop: '0.5rem' }}>
                      {stores.map(store => (
                        <label key={store.id} className="gr-check" style={{ padding: '0.4rem 0.75rem', border: '1px solid var(--gray-300)', borderRadius: 'var(--radius-pill)' }}>
                          <input
                            type="checkbox"
                            checked={form.storeIds.includes(store.id)}
                            onChange={(e) => {
                              if (e.target.checked) {
                                setForm({ ...form, storeIds: [...form.storeIds, store.id] });
                              } else {
                                setForm({ ...form, storeIds: form.storeIds.filter(id => id !== store.id) });
                              }
                            }}
                          />
                          <span style={{ fontSize: '0.875rem' }}>{store.name}</span>
                        </label>
                      ))}
                    </div>
                  </div>
                )}
              </div>
              {error && (
                <div className="modal-error">
                  <X size={16} style={{ marginRight: '0.5rem' }} />
                  {error}
                </div>
              )}
              <div className="gr-modal__foot">
                <Button
                  type="button"
                  variant="secondary"
                  onClick={() => setShowModal(false)}
                  disabled={isSubmitting}
                >
                  Cancel
                </Button>
                <Button
                  type="submit"
                  variant="primary"
                  isLoading={isSubmitting}
                  loadingText={editingUser ? 'Updating...' : 'Adding...'}
                >
                  {editingUser ? 'Update User' : 'Add User'}
                </Button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Password Modal */}
      {showPasswordModal && passwordUser && (
        <div className="gr-modal-live is-open" onClick={() => setShowPasswordModal(false)}>
          <div className="gr-modal" style={{ maxWidth: '450px' }} onClick={e => e.stopPropagation()}>
            <div className="gr-modal__head">
              <h2>Reset Password</h2>
              <button className="gr-iconbtn" onClick={() => setShowPasswordModal(false)}>
                <X size={20} />
              </button>
            </div>
            <form onSubmit={handlePasswordChange}>
              <div className="gr-modal__body">
                {/* User Info */}
                <div style={{
                  padding: '1rem',
                  background: 'var(--gray-50)',
                  borderRadius: 'var(--radius)',
                  marginBottom: '1.5rem',
                  display: 'flex',
                  alignItems: 'center',
                  gap: '1rem'
                }}>
                  <div style={{
                    width: '48px',
                    height: '48px',
                    borderRadius: '50%',
                    background: 'var(--primary)',
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'center',
                    color: 'white',
                    fontWeight: 600,
                    fontSize: '1.2rem'
                  }}>
                    {passwordUser.name?.split(' ').map((n: string) => n[0]).join('').toUpperCase()}
                  </div>
                  <div>
                    <div style={{ fontWeight: 600, color: 'var(--dark)' }}>{passwordUser.name}</div>
                    <div style={{ fontSize: '0.875rem', color: 'var(--gray-600)' }}>{passwordUser.username}</div>
                    <div style={{ fontSize: '0.8rem', color: 'var(--gray-500)', textTransform: 'capitalize' }}>
                      {passwordUser.role.replace('_', ' ')}
                    </div>
                  </div>
                </div>

                {passwordError && (
                  <div style={{
                    padding: '0.75rem',
                    background: 'rgba(229,57,53, 0.1)',
                    color: 'var(--danger)',
                    borderRadius: 'var(--radius)',
                    marginBottom: '1rem',
                    fontSize: '0.9rem'
                  }}>
                    {passwordError}
                  </div>
                )}

                <div className="gr-field">
                  <label>New Password</label>
                  <div style={{ position: 'relative' }}>
                    <input
                      type={showPassword ? 'text' : 'password'}
                      value={passwordForm.password}
                      onChange={e => setPasswordForm({ ...passwordForm, password: e.target.value })}
                      placeholder="Enter new password (min 6 characters)"
                      required
                      minLength={6}
                      style={{ paddingRight: '40px' }}
                    />
                    <button
                      type="button"
                      onClick={() => setShowPassword(!showPassword)}
                      style={{
                        position: 'absolute',
                        right: '10px',
                        top: '50%',
                        transform: 'translateY(-50%)',
                        background: 'none',
                        border: 'none',
                        cursor: 'pointer',
                        color: 'var(--gray-500)',
                        padding: '4px'
                      }}
                    >
                      {showPassword ? <EyeOff size={18} /> : <Eye size={18} />}
                    </button>
                  </div>
                </div>
                <div className="gr-field">
                  <label>Confirm Password</label>
                  <input
                    type="password"
                    value={passwordForm.confirmPassword}
                    onChange={e => setPasswordForm({ ...passwordForm, confirmPassword: e.target.value })}
                    placeholder="Confirm the new password"
                    required
                  />
                </div>

                <p style={{
                  fontSize: '0.85rem',
                  color: 'var(--gray-500)',
                  marginTop: '1rem',
                  padding: '0.75rem',
                  background: 'var(--gray-50)',
                  borderRadius: 'var(--radius)'
                }}>
                  <strong>Note:</strong> This will immediately change the user's password. 
                  They will need to use the new password on their next login.
                </p>
              </div>
              <div className="gr-modal__foot">
                <Button
                  type="button"
                  variant="secondary"
                  onClick={() => setShowPasswordModal(false)}
                  disabled={isPasswordSubmitting}
                >
                  Cancel
                </Button>
                <Button
                  type="submit"
                  variant="primary"
                  isLoading={isPasswordSubmitting}
                  loadingText="Resetting..."
                  leftIcon={<Lock size={16} />}
                >
                  Reset Password
                </Button>
              </div>
            </form>
          </div>
        </div>
      )}

      <ConfirmDialog
        isOpen={confirmState.isOpen}
        title={confirmState.title}
        message={confirmState.message}
        confirmLabel={confirmState.confirmLabel}
        cancelLabel={confirmState.cancelLabel}
        variant={confirmState.variant}
        onConfirm={handleConfirm}
        onCancel={handleCancel}
      />
    </div>
  );
};

export default Users;
